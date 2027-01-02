//! The typed Liberty reader.

use craft_api::diag::{Code, Diagnostic};

use crate::codes::{
    LIB0001, LIB0004, LIB0005, LIB0006, LIB0007, LIB0009, LIB0010, LIB0011, LIB0012, LIB0013,
    LIB0014, LIB0015, LIB0016, LIB0017, LIB0018, LIB0019, LIB0020, LIB0022, LIB0023, LIB0024,
    LIB0025, LIB0026,
};
use crate::constructs;
use crate::include::Includes;
use crate::model::{
    BaseCurves, Bus, BusKind, BusType, COMB_INPUTS, CcsnStage, Cell, CellAreaDef, CompactCcs,
    CompactCcsPower, CompactLutTemplate, CurrentVector, CurveY, DcCurrent, DcCurrentTemplate,
    DynamicCurrent, GateLeakage, Include, IndexList, InputVoltage, InternalPower,
    IntrinsicCapacitance, IntrinsicParasitic, IntrinsicResistance, LeakageCurrent, LeakageGroup,
    LeakagePgCurrent, Library, LutValues, MinPeriod, MinPulseWidth, OcvArc, OcvDerate,
    OcvDerateFactors, OcvDerateType, OcvPath, OcvRf, OcvStat, OcvTable, OcvTableTemplate,
    OcvVariable, OperatingConditions, OutputCurrent, OutputCurrentTemplate, OutputVoltage,
    PadSlots, PgCurrent, PgCurrentTemplate, PgPin, Pin, PinThresholds, PowerRail, PowerSupply,
    ReceiverCapacitance, ReceiverTable, ReceiverTables, RetentionCondition, SdfEdges, Seq, SeqKind,
    SigmaType, SignalType, SwitchingGroup, Table, TableKind, Template, TestCell, TestPin,
    Thresholds, Timing, TotalCapacitance, VectorGroup, VoltageMap, VoltageStateRange,
    VoltageStateRangeList, WireLoad, WireLoadRange, WireLoadSelection, locate,
};
use crate::scan::{Event, Scanner, Value, ValueKind};
use craft_format::coverage::{Support, Tally};
use craft_format::{ReadResult, Span, Spanned};
use craft_text::num::Num;

/// The index product when it overflows `usize`; it never equals a value count.
const NO_PRODUCT: usize = usize::MAX;

/// The most files one read opens through `include_file` (`LIB0023`).
const MAX_INCLUDES: usize = 4096;

/// The most bytes of included text one read takes, counting a file once for each statement
/// that includes it (`LIB0025`). It bounds the time and the memory of a few large files that
/// are included again and again. The offsets of the model are `u32`: the main file and the
/// included text together must also fit in them, or the read is `LIB0025` too.
const MAX_INCLUDE_BYTES: u64 = 256 << 20;

/// A `leakage_power` group under construction: the `value` is required, so it is checked when
/// the group ends.
struct LeakageBuild {
    mode: bool,
    when: Option<String>,
    value: Option<Num>,
    related_pg_pin: Option<String>,
    span: Span,
}

/// The group a `vector` group is in: it decides which indices hold one number.
#[derive(Clone, Copy)]
enum VectorOwner {
    /// `output_current_rise` or `output_current_fall`, and `output_voltage_*`: two indices of
    /// one number, then the times.
    Driver,
    /// `propagated_noise_low` or `propagated_noise_high`: three indices of one number, then the
    /// times.
    Noise,
    /// `pg_current`: the lengths are not fixed (Reference Manual R-2020.09, p155).
    PgCurrent,
}

/// A group under construction.
#[allow(
    clippy::large_enum_variant,
    reason = "one frame per open group, a few deep; the library frame is the largest and a box would only move the fields"
)]
enum Frame {
    Library(Library),
    Template(Template),
    Cell(Cell),
    Pin(Pin),
    Bus(Bus),
    Type(BusType),
    PgPin(PgPin),
    Seq(Seq),
    TestCell(TestCell),
    TestPin(TestPin),
    Timing(Timing),
    Table(TableKind, Table),
    /// A `rise_power`, `fall_power` or `power` table: the group name and the table.
    PowerTable(&'static str, Table),
    Leakage(LeakageBuild),
    InternalPower(InternalPower),
    MinPulseWidth(MinPulseWidth),
    MinPeriod(MinPeriod),
    WireLoad(WireLoad),
    WireLoadSelection(WireLoadSelection),
    InputVoltage(InputVoltage),
    OutputVoltage(OutputVoltage),
    OperatingConditions(OperatingConditions),
    PowerSupply(PowerSupply),
    VoltageStateRangeList(VoltageStateRangeList),
    PgCurrentTemplate(PgCurrentTemplate),
    RetentionCondition(RetentionCondition),
    DcCurrent(DcCurrent),
    OutputCurrentTemplate(OutputCurrentTemplate),
    BaseCurves(BaseCurves),
    CompactLutTemplate(CompactLutTemplate),
    /// An `output_current_rise` (true) or `output_current_fall` (false) group.
    OutputCurrent(bool, OutputCurrent),
    /// A `vector` group and the group it is in.
    Vector(VectorOwner, CurrentVector),
    DcCurrentTemplate(DcCurrentTemplate),
    /// A `ccsn_first_stage` or `ccsn_last_stage` group: its name and the group.
    Ccsn(&'static str, CcsnStage),
    /// An `output_voltage_*` or `propagated_noise_*` group: its name and the group.
    VectorGroup(&'static str, VectorGroup),
    DynamicCurrent(DynamicCurrent),
    SwitchingGroup(SwitchingGroup),
    /// A `pg_current` group of a `switching_group`.
    PgCurrent(PgCurrent),
    CompactCcsPower(CompactCcsPower),
    IntrinsicParasitic(IntrinsicParasitic),
    IntrinsicCapacitance(IntrinsicCapacitance),
    IntrinsicResistance(IntrinsicResistance),
    TotalCapacitance(TotalCapacitance),
    LutValues(LutValues),
    LeakageCurrent(LeakageCurrent),
    /// A `pg_current` group of a `leakage_current` group.
    LeakagePgCurrent(LeakagePgCurrent),
    GateLeakage(GateLeakage),
    /// A `compact_ccs_*` group: its name and the group.
    CompactCcs(&'static str, CompactCcs),
    ReceiverCapacitance(ReceiverCapacitance),
    /// A `receiver_capacitance1_*` or `receiver_capacitance2_*` group: its name and the table.
    ReceiverTable(&'static str, ReceiverTable),
    OcvTableTemplate(OcvTableTemplate),
    OcvDerate(OcvDerate),
    OcvFactors(OcvDerateFactors),
    /// A variation table of a timing group: its group name and the table.
    OcvTable(&'static str, OcvTable),
}

impl Frame {
    /// The context name used in the construct table.
    fn context(&self) -> &'static str {
        match self {
            Frame::Library(_) => "library",
            Frame::Template(t) if t.power => "power_lut_template",
            Frame::Template(_) => "lu_table_template",
            Frame::Cell(_) => "cell",
            Frame::Pin(_) => "pin",
            Frame::Bus(b) => match b.kind {
                BusKind::Bus => "bus",
                BusKind::Bundle => "bundle",
            },
            Frame::Type(_) => "type",
            Frame::PgPin(_) => "pg_pin",
            Frame::Seq(s) => match s.kind {
                SeqKind::Ff => "ff",
                SeqKind::Latch => "latch",
            },
            Frame::TestCell(_) => "test_cell",
            Frame::TestPin(_) => "test_cell.pin",
            Frame::Timing(_) => "timing",
            Frame::Table(..) => "table",
            Frame::PowerTable(name, _)
            | Frame::CompactCcs(name, _)
            | Frame::ReceiverTable(name, _)
            | Frame::Ccsn(name, _)
            | Frame::OcvTable(name, _)
            | Frame::VectorGroup(name, _) => name,
            Frame::OcvTableTemplate(_) => "ocv_table_template",
            Frame::OcvDerate(_) => "ocv_derate",
            Frame::OcvFactors(_) => "ocv_derate_factors",
            Frame::Leakage(_) => "leakage_power",
            Frame::InternalPower(_) => "internal_power",
            Frame::MinPulseWidth(_) => "min_pulse_width",
            Frame::MinPeriod(_) => "minimum_period",
            Frame::WireLoad(_) => "wire_load",
            Frame::WireLoadSelection(_) => "wire_load_selection",
            Frame::InputVoltage(_) => "input_voltage",
            Frame::OutputVoltage(_) => "output_voltage",
            Frame::OperatingConditions(_) => "operating_conditions",
            Frame::PowerSupply(_) => "power_supply",
            Frame::VoltageStateRangeList(_) => "voltage_state_range_list",
            Frame::PgCurrentTemplate(_) => "pg_current_template",
            Frame::RetentionCondition(_) => "retention_condition",
            Frame::DcCurrent(_) => "dc_current",
            Frame::OutputCurrentTemplate(_) => "output_current_template",
            Frame::BaseCurves(_) => "base_curves",
            Frame::CompactLutTemplate(_) => "compact_lut_template",
            Frame::OutputCurrent(true, _) => "output_current_rise",
            Frame::OutputCurrent(false, _) => "output_current_fall",
            Frame::Vector(..) => "vector",
            Frame::ReceiverCapacitance(_) => "receiver_capacitance",
            Frame::DcCurrentTemplate(_) => "dc_current_template",
            Frame::DynamicCurrent(_) => "dynamic_current",
            Frame::SwitchingGroup(_) => "switching_group",
            Frame::PgCurrent(_) | Frame::LeakagePgCurrent(_) => "pg_current",
            Frame::CompactCcsPower(_) => "compact_ccs_power",
            Frame::IntrinsicParasitic(_) => "intrinsic_parasitic",
            Frame::IntrinsicCapacitance(_) => "intrinsic_capacitance",
            Frame::IntrinsicResistance(_) => "intrinsic_resistance",
            Frame::TotalCapacitance(_) => "total_capacitance",
            Frame::LutValues(_) => "lut_values",
            Frame::LeakageCurrent(_) => "leakage_current",
            Frame::GateLeakage(_) => "gate_leakage",
        }
    }

    fn set_end(&mut self, end: u64) {
        let span = match self {
            Frame::Library(x) => &mut x.span,
            Frame::Template(x) => &mut x.span,
            Frame::Cell(x) => &mut x.span,
            Frame::Pin(x) => &mut x.span,
            Frame::Bus(x) => &mut x.span,
            Frame::Type(x) => &mut x.span,
            Frame::PgPin(x) => &mut x.span,
            Frame::Seq(x) => &mut x.span,
            Frame::TestCell(x) => &mut x.span,
            Frame::TestPin(x) => &mut x.span,
            Frame::Timing(x) => &mut x.span,
            Frame::Table(_, x) | Frame::PowerTable(_, x) => &mut x.span,
            Frame::Leakage(x) => &mut x.span,
            Frame::InternalPower(x) => &mut x.span,
            Frame::MinPulseWidth(x) => &mut x.span,
            Frame::MinPeriod(x) => &mut x.span,
            Frame::WireLoad(x) => &mut x.span,
            Frame::WireLoadSelection(x) => &mut x.span,
            Frame::InputVoltage(x) => &mut x.span,
            Frame::OutputVoltage(x) => &mut x.span,
            Frame::OperatingConditions(x) => &mut x.span,
            Frame::PowerSupply(x) => &mut x.span,
            Frame::VoltageStateRangeList(x) => &mut x.span,
            Frame::PgCurrentTemplate(x) => &mut x.span,
            Frame::RetentionCondition(x) => &mut x.span,
            Frame::DcCurrent(x) => {
                x.table.span.end = end;
                &mut x.span
            }
            Frame::OutputCurrentTemplate(x) => &mut x.span,
            Frame::BaseCurves(x) => &mut x.span,
            Frame::CompactLutTemplate(x) => &mut x.span,
            Frame::OutputCurrent(_, x) => &mut x.span,
            Frame::Vector(_, x) => &mut x.span,
            Frame::DcCurrentTemplate(x) => &mut x.span,
            Frame::Ccsn(_, x) => &mut x.span,
            Frame::VectorGroup(_, x) => &mut x.span,
            Frame::DynamicCurrent(x) => &mut x.span,
            Frame::SwitchingGroup(x) => &mut x.span,
            Frame::PgCurrent(x) => &mut x.span,
            Frame::CompactCcsPower(x) => &mut x.span,
            Frame::IntrinsicParasitic(x) => &mut x.span,
            Frame::IntrinsicCapacitance(x) => &mut x.span,
            Frame::IntrinsicResistance(x) => &mut x.span,
            Frame::TotalCapacitance(x) => &mut x.span,
            Frame::LutValues(x) => &mut x.span,
            Frame::LeakageCurrent(x) => &mut x.span,
            Frame::LeakagePgCurrent(x) => &mut x.span,
            Frame::GateLeakage(x) => &mut x.span,
            Frame::CompactCcs(_, x) => &mut x.span,
            Frame::ReceiverCapacitance(x) => &mut x.span,
            Frame::ReceiverTable(_, x) => &mut x.span,
            Frame::OcvTableTemplate(x) => &mut x.span,
            Frame::OcvDerate(x) => &mut x.span,
            Frame::OcvFactors(x) => &mut x.span,
            Frame::OcvTable(_, x) => &mut x.table.span,
        };
        span.end = end;
    }
}

/// An attribute statement.
enum Stmt<'v, 'a> {
    /// `name : value ;`
    Simple(&'v Value<'a>),
    /// `name ( args ) ;`
    Complex(&'v [Value<'a>]),
}

/// A problem with one statement.
struct Problem {
    code: Code,
    why: String,
}

impl Problem {
    fn bad(why: impl Into<String>) -> Self {
        Problem {
            code: LIB0007,
            why: why.into(),
        }
    }
}

type Res<T> = Result<T, Problem>;

fn text(v: &Value<'_>) -> Res<String> {
    match v.kind {
        ValueKind::Str(b) => {
            let mut out = Vec::with_capacity(b.len());
            let mut i = 0;
            while i < b.len() {
                // Drop backslash-newline continuations inside the string.
                if b[i] == b'\\' {
                    let rest = &b[i + 1..];
                    if rest.starts_with(b"\n") {
                        i += 2;
                        continue;
                    }
                    if rest.starts_with(b"\r\n") {
                        i += 3;
                        continue;
                    }
                }
                out.push(b[i]);
                i += 1;
            }
            String::from_utf8(out).map_err(|_| Problem::bad("text is not valid UTF-8"))
        }
        ValueKind::Word(b) | ValueKind::Num { text: b, .. } => std::str::from_utf8(b)
            .map(str::to_owned)
            .map_err(|_| Problem::bad("text is not valid UTF-8")),
    }
}

fn num(v: &Value<'_>) -> Res<Num> {
    let t = text(v)?;
    Num::parse(t.trim()).ok_or_else(|| Problem::bad(format!("`{t}` is not a number")))
}

fn boolean(v: &Value<'_>) -> Res<bool> {
    let t = text(v)?;
    match t.trim().to_ascii_lowercase().as_str() {
        "true" => Ok(true),
        "false" => Ok(false),
        _ => Err(Problem::bad(format!("`{t}` is not `true` or `false`"))),
    }
}

fn spanned(v: &Value<'_>) -> Res<Spanned<String>> {
    Ok(Spanned {
        value: text(v)?,
        span: v.span,
    })
}

/// Numbers in the arguments; each argument is a number or a string of numbers separated by
/// commas and white space.
fn nums(args: &[Value<'_>]) -> Res<Vec<Num>> {
    let mut out = Vec::new();
    for a in args {
        let t = text(a)?;
        for piece in t.split(|c: char| c == ',' || c.is_whitespace()) {
            if piece.is_empty() {
                continue;
            }
            out.push(
                Num::parse(piece)
                    .ok_or_else(|| Problem::bad(format!("`{piece}` is not a number")))?,
            );
        }
    }
    Ok(out)
}

/// The two numbers of a complex attribute such as `input_voltage_range (low, high)`.
fn range(stmt: &Stmt<'_, '_>) -> Res<(Num, Num)> {
    let v = nums(complex(stmt)?)?;
    match <[Num; 2]>::try_from(v) {
        Ok([low, high]) => Ok((low, high)),
        Err(_) => Err(Problem::bad("expected `(low, high)`, two numbers")),
    }
}

/// The two values of a complex attribute such as `retention_pin (pin_class, disable_value)`.
fn pair(stmt: &Stmt<'_, '_>) -> Res<(Spanned<String>, Spanned<String>)> {
    let [a, b] = complex(stmt)? else {
        return Err(Problem::bad("expected two values"));
    };
    Ok((spanned(a)?, spanned(b)?))
}

/// The number of a simple attribute with the span of the statement.
fn num_at(stmt: &Stmt<'_, '_>, span: Span) -> Res<Spanned<Num>> {
    Ok(Spanned {
        value: num(simple(stmt)?)?,
        span,
    })
}

fn simple<'v, 'a>(stmt: &Stmt<'v, 'a>) -> Res<&'v Value<'a>> {
    match stmt {
        Stmt::Simple(v) => Ok(v),
        Stmt::Complex(_) => Err(Problem::bad("expected `name : value ;`")),
    }
}

fn complex<'v, 'a>(stmt: &Stmt<'v, 'a>) -> Res<&'v [Value<'a>]> {
    match stmt {
        Stmt::Complex(a) => Ok(a),
        Stmt::Simple(_) => Err(Problem::bad("expected `name ( values ) ;`")),
    }
}

/// The only argument of a group.
fn one_arg(args: &[Value<'_>]) -> Res<String> {
    match args {
        [a] => text(a),
        _ => Err(Problem::bad("expected exactly one argument")),
    }
}

/// `define_cell_area (area_name, resource_type)`: a definition applies to the cells after it, a
/// name has one resource type and is not an attribute of a cell.
fn define_cell_area(l: &mut Library, stmt: &Stmt<'_, '_>, span: Span) -> Res<()> {
    let [n, r] = complex(stmt)? else {
        return Err(Problem::bad("expected `(area_name, resource_type)`"));
    };
    let resource = text(r)?;
    if !matches!(
        resource.as_str(),
        "pad_slots" | "pad_input_driver_sites" | "pad_output_driver_sites" | "pad_driver_sites"
    ) {
        return Err(Problem::bad(format!("`{resource}` is not a resource type")));
    }
    let name = text(n)?;
    if !l.cells.is_empty() {
        return Err(Problem::bad(format!(
            "`{name}` is defined after a cell: a definition applies to the cells after it, so write it before the first cell"
        )));
    }
    if name != "bond_pads" && constructs::find("cell", &name).is_some() {
        return Err(Problem::bad(format!(
            "`{name}` is an attribute of a cell and cannot name a cell area resource"
        )));
    }
    match l.cell_areas.iter().find(|d| d.name == name) {
        Some(d) if d.resource != resource => {
            return Err(Problem::bad(format!(
                "`{name}` is defined as `{}` and as `{resource}`",
                d.resource
            )));
        }
        Some(_) => {}
        None => l.cell_areas.push(CellAreaDef {
            name,
            resource,
            span,
        }),
    }
    Ok(())
}

fn leakage_power_unit(l: &mut Library, stmt: &Stmt<'_, '_>, span: Span) -> Res<()> {
    let u = spanned(simple(stmt)?)?;
    let t = u.value.trim();
    let split = t
        .find(|c: char| !(c.is_ascii_digit() || c == '.'))
        .unwrap_or(t.len());
    let (value, unit) = t.split_at(split);
    let (Some(value), true) = (
        Num::parse(value),
        unit.chars().all(|c| c.is_ascii_alphabetic()) && !unit.is_empty(),
    ) else {
        return Err(Problem::bad(format!(
            "`{}` is not a number followed by a unit, such as `1nW`",
            u.value
        )));
    };
    l.leakage_power_unit = Some(Spanned {
        value: (value, unit.to_owned()),
        span,
    });
    Ok(())
}

fn library_attr(l: &mut Library, name: &str, stmt: &Stmt<'_, '_>, span: Span) -> Res<()> {
    match name {
        "time_unit" => l.time_unit = Some(spanned(simple(stmt)?)?),
        "bus_naming_style" => l.bus_naming_style = Some(spanned(simple(stmt)?)?),
        "capacitive_load_unit" => {
            let [n, u] = complex(stmt)? else {
                return Err(Problem::bad("expected `(value, unit)`"));
            };
            l.capacitive_load_unit = Some(Spanned {
                value: (num(n)?, text(u)?),
                span,
            });
        }
        "input_threshold_pct_rise" => l.thresholds.input_rise = Some(num_at(stmt, span)?),
        "input_threshold_pct_fall" => l.thresholds.input_fall = Some(num_at(stmt, span)?),
        "output_threshold_pct_rise" => l.thresholds.output_rise = Some(num_at(stmt, span)?),
        "output_threshold_pct_fall" => l.thresholds.output_fall = Some(num_at(stmt, span)?),
        "slew_lower_threshold_pct_rise" => {
            l.thresholds.slew_lower_rise = Some(num_at(stmt, span)?);
        }
        "slew_lower_threshold_pct_fall" => {
            l.thresholds.slew_lower_fall = Some(num_at(stmt, span)?);
        }
        "slew_upper_threshold_pct_rise" => {
            l.thresholds.slew_upper_rise = Some(num_at(stmt, span)?);
        }
        "slew_upper_threshold_pct_fall" => {
            l.thresholds.slew_upper_fall = Some(num_at(stmt, span)?);
        }
        "slew_derate_from_library" => l.thresholds.slew_derate = Some(num_at(stmt, span)?),
        "ocv_arc_depth" => set_once(&mut l.ocv_arc_depth, num(simple(stmt)?)?)?,
        "default_ocv_derate_group" => {
            set_once(&mut l.default_ocv_derate_group, spanned(simple(stmt)?)?)?;
        }
        "default_ocv_derate_distance_group" => {
            set_once(
                &mut l.default_ocv_derate_distance_group,
                spanned(simple(stmt)?)?,
            )?;
        }
        "default_max_transition" => l.default_max_transition = Some(num_at(stmt, span)?),
        "default_max_capacitance" => l.default_max_capacitance = Some(num_at(stmt, span)?),
        "default_max_fanout" => l.default_max_fanout = Some(num_at(stmt, span)?),
        "default_fanout_load" => l.default_fanout_load = Some(num_at(stmt, span)?),
        "default_wire_load" => l.default_wire_load = Some(spanned(simple(stmt)?)?),
        "default_wire_load_mode" => {
            let m = spanned(simple(stmt)?)?;
            if !matches!(m.value.as_str(), "top" | "segmented" | "enclosed") {
                return Err(Problem {
                    code: LIB0014,
                    why: format!("`{}` is not `top`, `segmented` or `enclosed`", m.value),
                });
            }
            l.default_wire_load_mode = Some(m);
        }
        "pulling_resistance_unit" => l.pulling_resistance_unit = Some(spanned(simple(stmt)?)?),
        "default_operating_conditions" => {
            l.default_operating_conditions = Some(spanned(simple(stmt)?)?);
        }
        "define_cell_area" => define_cell_area(l, stmt, span)?,
        "voltage_unit" => l.voltage_unit = Some(spanned(simple(stmt)?)?),
        "current_unit" => l.current_unit = Some(spanned(simple(stmt)?)?),
        "nom_voltage" => l.nom_voltage = Some(num_at(stmt, span)?),
        "nom_temperature" => l.nom_temperature = Some(num_at(stmt, span)?),
        "default_cell_leakage_power" => l.default_cell_leakage_power = Some(num_at(stmt, span)?),
        "leakage_power_unit" => leakage_power_unit(l, stmt, span)?,
        "voltage_map" => {
            let [n, v] = complex(stmt)? else {
                return Err(Problem::bad("expected `(name, value)`"));
            };
            l.voltage_maps.push(VoltageMap {
                name: text(n)?,
                value: num(v)?,
                span,
            });
        }
        "delay_model" => {
            let m = spanned(simple(stmt)?)?;
            let ok = m.value == "table_lookup";
            l.delay_model = Some(m);
            if !ok {
                return Err(Problem {
                    code: LIB0012,
                    why: "only `delay_model : table_lookup` is supported".to_owned(),
                });
            }
        }
        _ => return Err(Problem::bad("unexpected statement shape")),
    }
    Ok(())
}

/// The value of `n` as a `u32` when it is a whole number in range.
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "the range and the fraction are checked first"
)]
fn whole(n: &Num) -> Option<u32> {
    (n.value >= 0.0 && n.value.fract() == 0.0 && n.value <= f64::from(u32::MAX))
        .then_some(n.value as u32)
}

/// The attributes of a `wire_load` group. `fanout_length` takes the fanout and the length, and
/// may carry the three statistics of the reference (average capacitance, standard deviation,
/// number of nets), which the model does not use.
fn wire_load_attr(w: &mut WireLoad, name: &str, stmt: &Stmt<'_, '_>) -> Res<()> {
    match name {
        "area" => w.area = Some(num(simple(stmt)?)?),
        "capacitance" => w.capacitance = Some(num(simple(stmt)?)?),
        "resistance" => w.resistance = Some(num(simple(stmt)?)?),
        "slope" => w.slope = Some(num(simple(stmt)?)?),
        "fanout_length" => {
            let args = complex(stmt)?;
            if !(2..=5).contains(&args.len()) {
                return Err(Problem::bad(
                    "expected `(fanout, length)` and at most three statistics",
                ));
            }
            let f = num(&args[0])?;
            let fanout = whole(&f).ok_or_else(|| {
                Problem::bad(format!("fanout `{}` is not a whole number", f.text))
            })?;
            let length = num(&args[1])?;
            for a in &args[2..] {
                num(a)?;
            }
            if let Some(&(prev, _)) = w.fanout_length.last()
                && fanout <= prev
            {
                return Err(Problem {
                    code: LIB0013,
                    why: format!(
                        "fanout {fanout} of wire load `{}` follows {prev}; the fanouts must increase",
                        w.name
                    ),
                });
            }
            w.fanout_length.push((fanout, length));
        }
        _ => return Err(Problem::bad("unexpected statement shape")),
    }
    Ok(())
}

/// The attributes of a `wire_load_selection` group.
fn wire_load_selection_attr(w: &mut WireLoadSelection, name: &str, stmt: &Stmt<'_, '_>) -> Res<()> {
    match name {
        "wire_load_from_area" => {
            let [min, max, model] = complex(stmt)? else {
                return Err(Problem::bad("expected `(min, max, model)`"));
            };
            let (min, max) = (num(min)?, num(max)?);
            if min.value > max.value {
                return Err(Problem::bad(format!(
                    "the area range `{}` to `{}` is empty",
                    min.text, max.text
                )));
            }
            w.ranges.push(WireLoadRange {
                min,
                max,
                model: text(model)?,
            });
        }
        _ => return Err(Problem::bad("unexpected statement shape")),
    }
    Ok(())
}

fn template_attr(t: &mut Template, name: &str, stmt: &Stmt<'_, '_>) -> Res<()> {
    match name {
        "variable_1" | "variable_2" | "variable_3" => t.variables.push(text(simple(stmt)?)?),
        "index_1" | "index_2" | "index_3" => t.index.push(nums(complex(stmt)?)?),
        _ => return Err(Problem::bad("unexpected statement shape")),
    }
    Ok(())
}

fn cell_attr(c: &mut Cell, name: &str, stmt: &Stmt<'_, '_>) -> Res<()> {
    match name {
        "input_voltage_range" => {
            c.input_voltage_range = Some(range(stmt)?);
            return Ok(());
        }
        "output_voltage_range" => {
            c.output_voltage_range = Some(range(stmt)?);
            return Ok(());
        }
        _ => {}
    }
    match name {
        "area" => c.area = Some(num(simple(stmt)?)?),
        "cell_footprint" => c.footprint = Some(text(simple(stmt)?)?),
        "dont_use" => c.dont_use = boolean(simple(stmt)?)?,
        "pad_cell" => c.pad_cell = boolean(simple(stmt)?)?,
        "is_filler_cell" => c.is_filler_cell = boolean(simple(stmt)?)?,
        "dont_touch" => c.dont_touch = boolean(simple(stmt)?)?,
        "clock_gating_integrated_cell" => {
            c.clock_gating_integrated_cell = Some(spanned(simple(stmt)?)?);
        }
        "is_clock_gating_cell" => c.is_clock_gating_cell = Some(boolean(simple(stmt)?)?),
        "is_isolation_cell" => c.is_isolation_cell = boolean(simple(stmt)?)?,
        "is_clock_isolation_cell" => c.is_clock_isolation_cell = boolean(simple(stmt)?)?,
        "is_level_shifter" => c.is_level_shifter = boolean(simple(stmt)?)?,
        "level_shifter_type" => c.level_shifter_type = Some(text(simple(stmt)?)?),
        "always_on" => c.always_on = boolean(simple(stmt)?)?,
        "retention_cell" => c.retention_cell = Some(text(simple(stmt)?)?),
        "switch_cell_type" => c.switch_cell_type = Some(text(simple(stmt)?)?),
        "bus_naming_style" => c.bus_naming_style = Some(spanned(simple(stmt)?)?),
        "cell_leakage_power" => c.cell_leakage_power = Some(num(simple(stmt)?)?),
        "power_cell_type" => c.power_cell_type = Some(spanned(simple(stmt)?)?),
        "power_gating_cell" => c.power_gating_cell = Some(spanned(simple(stmt)?)?),
        "is_macro_cell" => c.is_macro_cell = Some(boolean(simple(stmt)?)?),
        "is_decap_cell" => c.is_decap_cell = Some(boolean(simple(stmt)?)?),
        "is_tap_cell" => c.is_tap_cell = Some(boolean(simple(stmt)?)?),
        "antenna_diode_type" => c.antenna_diode_type = Some(spanned(simple(stmt)?)?),
        "ocv_arc_depth" => set_once(&mut c.ocv_arc_depth, num(simple(stmt)?)?)?,
        "ocv_derate_group" => set_once(&mut c.ocv_derate_group, spanned(simple(stmt)?)?)?,
        "ocv_derate_distance_group" => {
            set_once(&mut c.ocv_derate_distance_group, spanned(simple(stmt)?)?)?;
        }
        _ => return Err(Problem::bad("unexpected statement shape")),
    }
    Ok(())
}

fn operating_conditions_attr(
    o: &mut OperatingConditions,
    name: &str,
    stmt: &Stmt<'_, '_>,
) -> Res<()> {
    let v = simple(stmt)?;
    match name {
        "process" => o.process = Some(num(v)?),
        "temperature" => o.temperature = Some(num(v)?),
        "voltage" => o.voltage = Some(num(v)?),
        "tree_type" => o.tree_type = Some(spanned(v)?),
        "process_label" => o.process_label = Some(spanned(v)?),
        "calc_mode" => o.calc_mode = Some(spanned(v)?),
        _ => return Err(Problem::bad("unexpected statement shape")),
    }
    Ok(())
}

fn power_supply_attr(p: &mut PowerSupply, name: &str, stmt: &Stmt<'_, '_>, span: Span) -> Res<()> {
    match name {
        "default_power_rail" => p.default_power_rail = Some(spanned(simple(stmt)?)?),
        "power_rail" => {
            let [n, v] = complex(stmt)? else {
                return Err(Problem::bad("expected `(name, voltage)`"));
            };
            p.power_rails.push(PowerRail {
                name: text(n)?,
                voltage: num(v)?,
                span,
            });
        }
        _ => return Err(Problem::bad("unexpected statement shape")),
    }
    Ok(())
}

/// `voltage_state_range (pg_state, nom)`, `(pg_state, min, max)` or `(pg_state, min, nom, max)`
/// (Reference Manual R-2020.09, p93).
fn voltage_state_range_attr(
    l: &mut VoltageStateRangeList,
    name: &str,
    stmt: &Stmt<'_, '_>,
    span: Span,
) -> Res<()> {
    if name != "voltage_state_range" {
        return Err(Problem::bad("unexpected statement shape"));
    }
    let [state, values @ ..] = complex(stmt)? else {
        return Err(Problem::bad("expected `(pg_state, voltages)`"));
    };
    let mut n = values.iter().map(num);
    let (min, nom, max) = match values.len() {
        1 => (None, n.next().transpose()?, None),
        2 => {
            let min = n.next().transpose()?;
            (min, None, n.next().transpose()?)
        }
        3 => {
            let min = n.next().transpose()?;
            let nom = n.next().transpose()?;
            (min, nom, n.next().transpose()?)
        }
        _ => {
            return Err(Problem::bad(
                "expected `(pg_state, nom)`, `(pg_state, min, max)` or `(pg_state, min, nom, max)`",
            ));
        }
    };
    l.ranges.push(VoltageStateRange {
        state: text(state)?,
        min,
        nom,
        max,
        span,
    });
    Ok(())
}

fn pg_current_template_attr(t: &mut PgCurrentTemplate, name: &str, stmt: &Stmt<'_, '_>) -> Res<()> {
    match name {
        "variable_1" | "variable_2" | "variable_3" | "variable_4" => {
            t.variables.push(text(simple(stmt)?)?);
        }
        "index_1" | "index_2" | "index_3" | "index_4" => t.index.push(nums(complex(stmt)?)?),
        _ => return Err(Problem::bad("unexpected statement shape")),
    }
    Ok(())
}

fn retention_condition_attr(
    r: &mut RetentionCondition,
    name: &str,
    stmt: &Stmt<'_, '_>,
) -> Res<()> {
    let v = spanned(simple(stmt)?)?;
    match name {
        "power_down_function" => r.power_down_function = Some(v),
        "required_condition" => r.required_condition = Some(v),
        _ => return Err(Problem::bad("unexpected statement shape")),
    }
    Ok(())
}

fn dc_current_attr(d: &mut DcCurrent, name: &str, stmt: &Stmt<'_, '_>) -> Res<()> {
    match name {
        "related_switch_pin" => d.related_switch_pin = Some(spanned(simple(stmt)?)?),
        "related_pg_pin" => d.related_pg_pin = Some(spanned(simple(stmt)?)?),
        "related_internal_pg_pin" => d.related_internal_pg_pin = Some(spanned(simple(stmt)?)?),
        _ => return table_attr(&mut d.table, name, stmt),
    }
    Ok(())
}

/// The slot of a receiver table by its group name.
fn receiver_slot<'a>(t: &'a mut ReceiverTables, name: &str) -> &'a mut Option<ReceiverTable> {
    match name {
        "receiver_capacitance1_rise" => &mut t.rise1,
        "receiver_capacitance1_fall" => &mut t.fall1,
        "receiver_capacitance2_rise" => &mut t.rise2,
        _ => &mut t.fall2,
    }
}

/// Sets an attribute that a group can have once.
fn set_once<T>(slot: &mut Option<T>, v: T) -> Res<()> {
    if slot.is_some() {
        return Err(Problem::bad("given twice in one group"));
    }
    *slot = Some(v);
    Ok(())
}

/// The numbers of an attribute written as `name : value ;` or `name ( values ) ;`.
fn nums_of(stmt: &Stmt<'_, '_>) -> Res<Vec<Num>> {
    match stmt {
        Stmt::Simple(v) => nums(std::slice::from_ref(*v)),
        Stmt::Complex(a) => nums(a),
    }
}

/// The names of a complex attribute such as `index_3 ("init_current, peak_current")`: the
/// arguments split at commas and white space.
fn words(args: &[Value<'_>]) -> Res<Vec<String>> {
    let mut out = Vec::new();
    for a in args {
        let t = text(a)?;
        out.extend(
            t.split(|c: char| c == ',' || c.is_whitespace())
                .filter(|w| !w.is_empty())
                .map(str::to_owned),
        );
    }
    Ok(out)
}

/// One row of numbers for each argument.
fn rows(args: &[Value<'_>]) -> Res<Vec<Vec<Num>>> {
    args.iter().map(|a| nums(std::slice::from_ref(a))).collect()
}

fn output_current_template_attr(
    t: &mut OutputCurrentTemplate,
    name: &str,
    stmt: &Stmt<'_, '_>,
) -> Res<()> {
    match name {
        "variable_1" | "variable_2" | "variable_3" => t.variables.push(text(simple(stmt)?)?),
        "index_1" | "index_2" | "index_3" => t.index.push(nums(complex(stmt)?)?),
        _ => return Err(Problem::bad("unexpected statement shape")),
    }
    Ok(())
}

fn base_curves_attr(b: &mut BaseCurves, name: &str, stmt: &Stmt<'_, '_>) -> Res<()> {
    match name {
        "base_curve_type" => {
            let values: Vec<&Value<'_>> = match stmt {
                Stmt::Simple(v) => vec![*v],
                Stmt::Complex(a) => a.iter().collect(),
            };
            for v in values {
                let w = spanned(v)?;
                if !matches!(w.value.as_str(), "ccs_half_curve" | "ccs_timing_half_curve") {
                    return Err(Problem::bad(format!(
                        "`{}` is not `ccs_half_curve` or `ccs_timing_half_curve`",
                        w.value
                    )));
                }
                b.curve_type.push(w);
            }
        }
        "curve_x" => set_once(&mut b.curve_x, nums(complex(stmt)?)?)?,
        "curve_y" => {
            let [id, rest @ ..] = complex(stmt)? else {
                return Err(Problem::bad("expected `(curve_id, \"values\")`"));
            };
            let id = whole(&num(id)?)
                .ok_or_else(|| Problem::bad("the curve identifier is not a whole number"))?;
            if b.curve_y.iter().any(|c| c.id == id) {
                return Err(Problem::bad(format!("curve identifier {id} given twice")));
            }
            b.curve_y.push(CurveY {
                id,
                values: nums(rest)?,
            });
        }
        _ => return Err(Problem::bad("unexpected statement shape")),
    }
    Ok(())
}

fn compact_lut_template_attr(
    t: &mut CompactLutTemplate,
    name: &str,
    stmt: &Stmt<'_, '_>,
) -> Res<()> {
    match name {
        "base_curves_group" => set_once(&mut t.base_curves_group, spanned(simple(stmt)?)?)?,
        "variable_1" | "variable_2" | "variable_3" => t.variables.push(text(simple(stmt)?)?),
        "index_1" => set_once(&mut t.index_1, nums(complex(stmt)?)?)?,
        "index_2" => set_once(&mut t.index_2, nums(complex(stmt)?)?)?,
        "index_3" => set_once(&mut t.index_3, words(complex(stmt)?)?)?,
        _ => return Err(Problem::bad("unexpected statement shape")),
    }
    Ok(())
}

/// The index of a vector for the input slew, the output load or a noise level is one number
/// (Reference Manual R-2020.09, p284; User Guide Volume 1, R-2020.09, p534).
fn one_number(v: Vec<Num>) -> Res<Vec<Num>> {
    if v.len() == 1 {
        Ok(v)
    } else {
        Err(Problem::bad(format!(
            "expected one number, found {}",
            v.len()
        )))
    }
}

fn vector_attr(
    owner: VectorOwner,
    v: &mut CurrentVector,
    name: &str,
    stmt: &Stmt<'_, '_>,
    span: Span,
) -> Res<()> {
    let index = |n: usize, stmt: &Stmt<'_, '_>| -> Res<Vec<Num>> {
        let v = nums_of(stmt)?;
        match (owner, n) {
            (VectorOwner::Driver, 1 | 2) | (VectorOwner::Noise, 1..=3) => one_number(v),
            _ => Ok(v),
        }
    };
    match name {
        "index_1" => set_once(&mut v.index_1, index(1, stmt)?)?,
        "index_2" => set_once(&mut v.index_2, index(2, stmt)?)?,
        "index_3" => set_once(&mut v.index_3, index(3, stmt)?)?,
        "index_4" | "index_output" if matches!(owner, VectorOwner::Driver) => {
            return Err(Problem::bad(
                "a driver vector has no `index_4` or `index_output` (Reference Manual R-2020.09, p284, p364)",
            ));
        }
        "reference_time" | "index_output" if matches!(owner, VectorOwner::Noise) => {
            return Err(Problem::bad(
                "a noise vector has no `reference_time` or `index_output` (Reference Manual R-2020.09, p284)",
            ));
        }
        "reference_time" => set_once(&mut v.reference_time, num_at(stmt, span)?)?,
        "index_4" => set_once(&mut v.index_4, index(4, stmt)?)?,
        "index_output" => set_once(&mut v.index_output, spanned(simple(stmt)?)?)?,
        "values" => {
            if !v.values.is_empty() {
                return Err(Problem::bad("given twice in one group"));
            }
            v.values = nums_of(stmt)?;
        }
        _ => return Err(Problem::bad("unexpected statement shape")),
    }
    Ok(())
}

/// The arguments of an attribute written as `name : value ;` or `name ( values ) ;`.
fn args_of<'v, 'a>(stmt: &Stmt<'v, 'a>) -> &'v [Value<'a>] {
    match stmt {
        Stmt::Simple(v) => std::slice::from_ref(*v),
        Stmt::Complex(a) => a,
    }
}

/// The words `rise` or `fall` of a switching condition.
fn switching_words(stmt: &Stmt<'_, '_>) -> Res<Vec<Spanned<String>>> {
    let mut out = Vec::new();
    for a in args_of(stmt) {
        let t = text(a)?;
        for w in t
            .split(|c: char| c == ',' || c.is_whitespace())
            .filter(|w| !w.is_empty())
        {
            if !matches!(w, "rise" | "fall") {
                return Err(Problem::bad(format!("`{w}` is not `rise` or `fall`")));
            }
            out.push(Spanned {
                value: w.to_owned(),
                span: a.span,
            });
        }
    }
    Ok(out)
}

/// A whole number written as `name : value ;` or `name ( value ) ;`.
fn count(stmt: &Stmt<'_, '_>) -> Res<u32> {
    let Ok([n]) = <[Num; 1]>::try_from(nums_of(stmt)?) else {
        return Err(Problem::bad("expected one number"));
    };
    whole(&n).ok_or_else(|| Problem::bad("expected a whole number"))
}

/// An index of a `compact_ccs_power` group: numbers, or names when an entry is no number.
fn index_list(stmt: &Stmt<'_, '_>) -> Res<IndexList> {
    let args = complex(stmt)?;
    let names = words(args)?;
    let numbers = names.iter().filter(|w| Num::parse(w).is_some()).count();
    if numbers == names.len() {
        Ok(IndexList::Numbers(nums(args)?))
    } else if numbers == 0 {
        Ok(IndexList::Names(names))
    } else {
        Err(Problem::bad(
            "an index holds numbers or names of curve parameters, not both",
        ))
    }
}

fn dc_current_template_attr(t: &mut DcCurrentTemplate, name: &str, stmt: &Stmt<'_, '_>) -> Res<()> {
    match name {
        "variable_1" | "variable_2" | "variable_3" => t.variables.push(text(simple(stmt)?)?),
        "index_1" | "index_2" | "index_3" => t.index.push(nums(complex(stmt)?)?),
        _ => return Err(Problem::bad("unexpected statement shape")),
    }
    Ok(())
}

fn ccsn_stage_attr(s: &mut CcsnStage, name: &str, stmt: &Stmt<'_, '_>) -> Res<()> {
    match name {
        "is_needed" => set_once(&mut s.is_needed, boolean(simple(stmt)?)?)?,
        "is_inverting" => set_once(&mut s.is_inverting, boolean(simple(stmt)?)?)?,
        "is_pass_gate" => set_once(&mut s.is_pass_gate, boolean(simple(stmt)?)?)?,
        "stage_type" => {
            let v = spanned(simple(stmt)?)?;
            if !matches!(v.value.as_str(), "pull_up" | "pull_down" | "both") {
                return Err(Problem::bad(format!(
                    "`{}` is not `pull_up`, `pull_down` or `both`",
                    v.value
                )));
            }
            set_once(&mut s.stage_type, v)?;
        }
        "miller_cap_rise" => set_once(&mut s.miller_cap_rise, num(simple(stmt)?)?)?,
        "miller_cap_fall" => set_once(&mut s.miller_cap_fall, num(simple(stmt)?)?)?,
        "related_ccb_node" => set_once(&mut s.related_ccb_node, spanned(simple(stmt)?)?)?,
        "when" => set_once(&mut s.when, spanned(simple(stmt)?)?)?,
        "mode" => set_once(&mut s.mode, pair(stmt)?)?,
        "input_signal_level" => set_once(&mut s.input_signal_level, spanned(simple(stmt)?)?)?,
        "output_signal_level" => set_once(&mut s.output_signal_level, spanned(simple(stmt)?)?)?,
        _ => return Err(Problem::bad("unexpected statement shape")),
    }
    Ok(())
}

fn dynamic_current_attr(d: &mut DynamicCurrent, name: &str, stmt: &Stmt<'_, '_>) -> Res<()> {
    match name {
        "when" => set_once(&mut d.when, spanned(simple(stmt)?)?)?,
        "related_inputs" => set_once(&mut d.related_inputs, spanned(simple(stmt)?)?)?,
        "related_outputs" => set_once(&mut d.related_outputs, spanned(simple(stmt)?)?)?,
        "typical_capacitances" => set_once(&mut d.typical_capacitances, nums_of(stmt)?)?,
        _ => return Err(Problem::bad("unexpected statement shape")),
    }
    Ok(())
}

fn switching_group_attr(g: &mut SwitchingGroup, name: &str, stmt: &Stmt<'_, '_>) -> Res<()> {
    match name {
        "input_switching_condition" => {
            let [w] = <[Spanned<String>; 1]>::try_from(switching_words(stmt)?)
                .map_err(|_| Problem::bad("expected one of `rise` or `fall`"))?;
            set_once(&mut g.input_switching_condition, w)?;
        }
        "output_switching_condition" => {
            if !g.output_switching_condition.is_empty() {
                return Err(Problem::bad("given twice in one group"));
            }
            g.output_switching_condition = switching_words(stmt)?;
        }
        "min_input_switching_count" => set_once(&mut g.min_input_switching_count, count(stmt)?)?,
        "max_input_switching_count" => set_once(&mut g.max_input_switching_count, count(stmt)?)?,
        _ => return Err(Problem::bad("unexpected statement shape")),
    }
    Ok(())
}

fn compact_ccs_power_attr(c: &mut CompactCcsPower, name: &str, stmt: &Stmt<'_, '_>) -> Res<()> {
    match name {
        "base_curves_group" => set_once(&mut c.base_curves_group, spanned(simple(stmt)?)?)?,
        "index_output" => set_once(&mut c.index_output, spanned(simple(stmt)?)?)?,
        "index_1" => set_once(&mut c.index_1, index_list(stmt)?)?,
        "index_2" => set_once(&mut c.index_2, index_list(stmt)?)?,
        "index_3" => set_once(&mut c.index_3, index_list(stmt)?)?,
        "index_4" => set_once(&mut c.index_4, index_list(stmt)?)?,
        "values" => {
            if !c.values.is_empty() {
                return Err(Problem::bad("given twice in one group"));
            }
            c.values = rows(complex(stmt)?)?;
        }
        _ => return Err(Problem::bad("unexpected statement shape")),
    }
    Ok(())
}

fn intrinsic_parasitic_attr(
    p: &mut IntrinsicParasitic,
    name: &str,
    stmt: &Stmt<'_, '_>,
) -> Res<()> {
    match name {
        "when" => set_once(&mut p.when, spanned(simple(stmt)?)?)?,
        "reference_pg_pin" => set_once(&mut p.reference_pg_pin, spanned(simple(stmt)?)?)?,
        "mode" => set_once(&mut p.mode, pair(stmt)?)?,
        _ => return Err(Problem::bad("unexpected statement shape")),
    }
    Ok(())
}

fn intrinsic_capacitance_attr(
    c: &mut IntrinsicCapacitance,
    name: &str,
    stmt: &Stmt<'_, '_>,
) -> Res<()> {
    match name {
        "value" => set_once(&mut c.value, num(simple(stmt)?)?)?,
        "reference_pg_pin" => set_once(&mut c.reference_pg_pin, spanned(simple(stmt)?)?)?,
        _ => return Err(Problem::bad("unexpected statement shape")),
    }
    Ok(())
}

fn intrinsic_resistance_attr(
    r: &mut IntrinsicResistance,
    name: &str,
    stmt: &Stmt<'_, '_>,
) -> Res<()> {
    match name {
        "related_output" => set_once(&mut r.related_output, spanned(simple(stmt)?)?)?,
        "value" => set_once(&mut r.value, num(simple(stmt)?)?)?,
        "reference_pg_pin" => set_once(&mut r.reference_pg_pin, spanned(simple(stmt)?)?)?,
        _ => return Err(Problem::bad("unexpected statement shape")),
    }
    Ok(())
}

fn lut_values_attr(l: &mut LutValues, name: &str, stmt: &Stmt<'_, '_>) -> Res<()> {
    match name {
        "index_1" => set_once(&mut l.index_1, nums(complex(stmt)?)?)?,
        "values" => {
            if !l.values.is_empty() {
                return Err(Problem::bad("given twice in one group"));
            }
            l.values = nums(complex(stmt)?)?;
        }
        _ => return Err(Problem::bad("unexpected statement shape")),
    }
    Ok(())
}

fn leakage_current_attr(l: &mut LeakageCurrent, name: &str, stmt: &Stmt<'_, '_>) -> Res<()> {
    match name {
        "when" => set_once(&mut l.when, spanned(simple(stmt)?)?)?,
        "value" => set_once(&mut l.value, num(simple(stmt)?)?)?,
        "mode" => set_once(&mut l.mode, pair(stmt)?)?,
        _ => return Err(Problem::bad("unexpected statement shape")),
    }
    Ok(())
}

fn gate_leakage_attr(g: &mut GateLeakage, name: &str, stmt: &Stmt<'_, '_>) -> Res<()> {
    let slot = match name {
        "input_low_value" => &mut g.input_low_value,
        "input_high_value" => &mut g.input_high_value,
        "zero_value" => &mut g.zero_value,
        "one_value" => &mut g.one_value,
        _ => return Err(Problem::bad("unexpected statement shape")),
    };
    set_once(slot, num(simple(stmt)?)?)
}

fn compact_ccs_attr(c: &mut CompactCcs, name: &str, stmt: &Stmt<'_, '_>) -> Res<()> {
    match name {
        "base_curves_group" => set_once(&mut c.base_curves_group, spanned(simple(stmt)?)?)?,
        "index_1" => set_once(&mut c.index_1, nums(complex(stmt)?)?)?,
        "index_2" => set_once(&mut c.index_2, nums(complex(stmt)?)?)?,
        "index_3" => set_once(&mut c.index_3, words(complex(stmt)?)?)?,
        "values" => {
            if !c.values.is_empty() {
                return Err(Problem::bad("given twice in one group"));
            }
            c.values = rows(complex(stmt)?)?;
        }
        _ => return Err(Problem::bad("unexpected statement shape")),
    }
    Ok(())
}

fn receiver_capacitance_attr(
    r: &mut ReceiverCapacitance,
    name: &str,
    stmt: &Stmt<'_, '_>,
) -> Res<()> {
    match name {
        "when" => set_once(&mut r.when, spanned(simple(stmt)?)?),
        "char_when" => set_once(&mut r.char_when, spanned(simple(stmt)?)?),
        "char_when_rise" => set_once(&mut r.char_when_rise, spanned(simple(stmt)?)?),
        "char_when_fall" => set_once(&mut r.char_when_fall, spanned(simple(stmt)?)?),
        "mode" => set_once(&mut r.mode, pair(stmt)?),
        _ => Err(Problem::bad("unexpected statement shape")),
    }
}

fn receiver_table_attr(t: &mut ReceiverTable, name: &str, stmt: &Stmt<'_, '_>) -> Res<()> {
    match name {
        "index_1" => set_once(&mut t.index_1, nums(complex(stmt)?)?)?,
        "index_2" => set_once(&mut t.index_2, nums(complex(stmt)?)?)?,
        "values" => {
            if !t.values.is_empty() {
                return Err(Problem::bad("given twice in one group"));
            }
            t.values = nums(complex(stmt)?)?;
        }
        _ => return Err(Problem::bad("unexpected statement shape")),
    }
    Ok(())
}

fn leakage_attr(g: &mut LeakageBuild, name: &str, stmt: &Stmt<'_, '_>) -> Res<()> {
    if name == "mode" {
        // The mode (a simple or a complex attribute) selects the group for one mode of the
        // cell: the fact is kept, the value is not.
        g.mode = true;
        return Ok(());
    }
    let v = simple(stmt)?;
    match name {
        "value" => g.value = Some(num(v)?),
        "when" => g.when = Some(text(v)?),
        "related_pg_pin" => g.related_pg_pin = Some(text(v)?),
        _ => return Err(Problem::bad("unexpected statement shape")),
    }
    Ok(())
}

fn internal_power_attr(g: &mut InternalPower, name: &str, stmt: &Stmt<'_, '_>) -> Res<()> {
    let v = simple(stmt)?;
    match name {
        "related_pin" => g
            .related_pin
            .extend(text(v)?.split_whitespace().map(str::to_owned)),
        "when" => g.when = Some(text(v)?),
        "related_pg_pin" => g.related_pg_pin = Some(text(v)?),
        _ => return Err(Problem::bad("unexpected statement shape")),
    }
    Ok(())
}

fn seq_attr(s: &mut Seq, name: &str, stmt: &Stmt<'_, '_>) -> Res<()> {
    let v = spanned(simple(stmt)?)?;
    match name {
        "clocked_on" | "enable" => s.clocked_on = Some(v),
        "next_state" | "data_in" => s.next_state = Some(v),
        "clear" => s.clear = Some(v),
        "preset" => s.preset = Some(v),
        "clocked_on_also" | "enable_also" => s.clocked_on_also = Some(v),
        "clear_preset_var1" => s.clear_preset_var1 = Some(v),
        "clear_preset_var2" => s.clear_preset_var2 = Some(v),
        "power_down_function" => s.power_down_function = Some(v),
        _ => return Err(Problem::bad("unexpected statement shape")),
    }
    Ok(())
}

/// The value of `signal_type`; a word that is not in the reference is `LIB0017`.
fn signal_type(v: &Value<'_>) -> Res<Spanned<SignalType>> {
    let t = spanned(v)?;
    match SignalType::parse(&t.value) {
        Some(s) => Ok(Spanned {
            value: s,
            span: t.span,
        }),
        None => Err(Problem {
            code: LIB0017,
            why: format!(
                "`{}` is not a value of `signal_type` (Reference Manual R-2020.09, p274)",
                t.value
            ),
        }),
    }
}

fn test_pin_attr(p: &mut TestPin, name: &str, stmt: &Stmt<'_, '_>) -> Res<()> {
    let v = simple(stmt)?;
    match name {
        "direction" => p.direction = Some(text(v)?),
        "function" => p.function = Some(spanned(v)?),
        "signal_type" => p.signal_type = Some(signal_type(v)?),
        _ => return Err(Problem::bad("unexpected statement shape")),
    }
    Ok(())
}

#[allow(clippy::too_many_lines, reason = "one arm for each pin attribute")]
fn pin_attr(p: &mut Pin, name: &str, stmt: &Stmt<'_, '_>, span: Span) -> Res<()> {
    // The complex attributes first: the others are `name : value ;`.
    match name {
        "input_voltage_range" => {
            p.input_voltage_range = Some(range(stmt)?);
            return Ok(());
        }
        "output_voltage_range" => {
            p.output_voltage_range = Some(range(stmt)?);
            return Ok(());
        }
        "retention_pin" => {
            p.retention_pin = Some(pair(stmt)?);
            return Ok(());
        }
        "power_gating_pin" => {
            p.power_gating_pin = Some(pair(stmt)?);
            return Ok(());
        }
        _ => {}
    }
    let v = simple(stmt)?;
    match name {
        "direction" => p.direction = Some(text(v)?),
        "capacitance" => p.capacitance = Some(num(v)?),
        "rise_capacitance" => p.rise_capacitance = Some(num(v)?),
        "fall_capacitance" => p.fall_capacitance = Some(num(v)?),
        "max_transition" => p.max_transition = Some(num(v)?),
        "max_capacitance" => p.max_capacitance = Some(num(v)?),
        "max_fanout" => p.max_fanout = Some(num(v)?),
        "fanout_load" => p.fanout_load = Some(num(v)?),
        "clock" => p.clock = boolean(v)?,
        "clock_gate_clock_pin" => p.clock_gate_clock_pin = Some(boolean(v)?),
        "clock_gate_enable_pin" => p.clock_gate_enable_pin = Some(boolean(v)?),
        "clock_gate_test_pin" => p.clock_gate_test_pin = Some(boolean(v)?),
        "clock_gate_obs_pin" => p.clock_gate_obs_pin = Some(boolean(v)?),
        "clock_gate_out_pin" => p.clock_gate_out_pin = Some(boolean(v)?),
        "function" => p.function = Some(spanned(v)?),
        "signal_type" => p.signal_type = Some(signal_type(v)?),
        "three_state" => p.three_state = Some(spanned(v)?),
        "is_pad" => p.is_pad = boolean(v)?,
        "drive_current" => p.drive_current = Some(num(v)?),
        "related_power_pin" => p.related_power_pin = Some(text(v)?),
        "related_ground_pin" => p.related_ground_pin = Some(text(v)?),
        "input_voltage" => p.input_voltage = Some(text(v)?),
        "output_voltage" => p.output_voltage = Some(text(v)?),
        "related_bias_pin" => p.related_bias_pin = Some(spanned(v)?),
        "power_down_function" => p.power_down_function = Some(spanned(v)?),
        "pg_function" => p.pg_function = Some(spanned(v)?),
        "switch_function" => p.switch_function = Some(spanned(v)?),
        "isolation_cell_enable_pin" => p.isolation_cell_enable_pin = Some(boolean(v)?),
        "isolation_cell_data_pin" => p.isolation_cell_data_pin = Some(boolean(v)?),
        "isolation_enable_condition" => p.isolation_enable_condition = Some(spanned(v)?),
        "level_shifter_enable_pin" => p.level_shifter_enable_pin = Some(boolean(v)?),
        "level_shifter_data_pin" => p.level_shifter_data_pin = Some(boolean(v)?),
        "input_signal_level" => p.input_signal_level = Some(spanned(v)?),
        "output_signal_level" => p.output_signal_level = Some(spanned(v)?),
        "always_on" => p.always_on = Some(boolean(v)?),
        "save_action" => p.save_action = Some(spanned(v)?),
        "restore_action" => p.restore_action = Some(spanned(v)?),
        "std_cell_main_rail" => p.std_cell_main_rail = Some(boolean(v)?),
        "antenna_diode_type" => p.antenna_diode_type = Some(spanned(v)?),
        "permit_power_down" => p.permit_power_down = Some(boolean(v)?),
        "alive_during_power_up" => p.alive_during_power_up = Some(boolean(v)?),
        "alive_during_partial_power_down" => {
            p.alive_during_partial_power_down = Some(boolean(v)?);
        }
        "input_threshold_pct_rise" => p.thresholds.input_rise = Some(num_at(stmt, span)?),
        "input_threshold_pct_fall" => p.thresholds.input_fall = Some(num_at(stmt, span)?),
        "slew_lower_threshold_pct_rise" => {
            p.thresholds.slew_lower_rise = Some(num_at(stmt, span)?);
        }
        "slew_lower_threshold_pct_fall" => {
            p.thresholds.slew_lower_fall = Some(num_at(stmt, span)?);
        }
        "slew_upper_threshold_pct_rise" => {
            p.thresholds.slew_upper_rise = Some(num_at(stmt, span)?);
        }
        "slew_upper_threshold_pct_fall" => {
            p.thresholds.slew_upper_fall = Some(num_at(stmt, span)?);
        }
        _ => return Err(Problem::bad("unexpected statement shape")),
    }
    Ok(())
}

/// The attributes of a `bus` or `bundle` group: `bus_type`, `members`, or any pin attribute
/// (Reference Manual R-2020.09, p129-130 and p136-138).
fn bus_attr(b: &mut Bus, name: &str, stmt: &Stmt<'_, '_>, span: Span) -> Res<()> {
    match name {
        "bus_type" => b.bus_type = Some(spanned(simple(stmt)?)?),
        "members" => {
            for a in complex(stmt)? {
                b.members
                    .extend(text(a)?.split(',').map(|m| m.trim().to_owned()));
            }
        }
        _ => return pin_attr(&mut b.attrs, name, stmt, span),
    }
    Ok(())
}

fn type_attr(t: &mut BusType, name: &str, stmt: &Stmt<'_, '_>) -> Res<()> {
    let v = simple(stmt)?;
    match name {
        "base_type" => t.base_type = Some(text(v)?),
        "data_type" => t.data_type = Some(text(v)?),
        "bit_width" => t.bit_width = Some(num(v)?),
        "bit_from" => t.bit_from = Some(num(v)?),
        "bit_to" => t.bit_to = Some(num(v)?),
        "downto" => t.downto = Some(boolean(v)?),
        _ => return Err(Problem::bad("unexpected statement shape")),
    }
    Ok(())
}

fn timing_attr(t: &mut Timing, name: &str, stmt: &Stmt<'_, '_>) -> Res<()> {
    let v = simple(stmt)?;
    match name {
        "related_pin" => t
            .related_pin
            .extend(text(v)?.split_whitespace().map(str::to_owned)),
        "timing_type" => t.timing_type = Some(text(v)?),
        "timing_sense" => t.timing_sense = Some(text(v)?),
        "when" => t.when = Some(text(v)?),
        "ocv_arc_depth" => set_once(&mut t.ocv_arc_depth, num(v)?)?,
        "sdf_cond" => set_once(&mut t.sdf_cond, spanned(v)?)?,
        "sdf_cond_start" => set_once(&mut t.sdf_cond_start, spanned(v)?)?,
        "sdf_cond_end" => set_once(&mut t.sdf_cond_end, spanned(v)?)?,
        "sdf_edges" => {
            let w = spanned(v)?;
            let Some(value) = SdfEdges::parse(&w.value) else {
                return Err(Problem::bad(format!(
                    "`{}` is not `noedge`, `start_edge`, `end_edge` or `both_edges` \
                     (Reference Manual R-2020.09, p328)",
                    w.value
                )));
            };
            set_once(
                &mut t.sdf_edges,
                Spanned {
                    value,
                    span: w.span,
                },
            )?;
        }
        _ => return Err(Problem::bad("unexpected statement shape")),
    }
    Ok(())
}

fn min_pulse_width_attr(g: &mut MinPulseWidth, name: &str, stmt: &Stmt<'_, '_>) -> Res<()> {
    let v = simple(stmt)?;
    match name {
        "constraint_high" => set_once(&mut g.constraint_high, num(v)?),
        "constraint_low" => set_once(&mut g.constraint_low, num(v)?),
        "when" => set_once(&mut g.when, spanned(v)?),
        "sdf_cond" => set_once(&mut g.sdf_cond, spanned(v)?),
        _ => Err(Problem::bad("unexpected statement shape")),
    }
}

fn min_period_attr(g: &mut MinPeriod, name: &str, stmt: &Stmt<'_, '_>) -> Res<()> {
    let v = simple(stmt)?;
    match name {
        "constraint" => set_once(&mut g.constraint, num(v)?),
        "when" => set_once(&mut g.when, spanned(v)?),
        "sdf_cond" => set_once(&mut g.sdf_cond, spanned(v)?),
        _ => Err(Problem::bad("unexpected statement shape")),
    }
}

fn table_attr(t: &mut Table, name: &str, stmt: &Stmt<'_, '_>) -> Res<()> {
    let args = complex(stmt)?;
    match name {
        "values" => t.values.extend(nums(args)?),
        "index_1" | "index_2" | "index_3" => t.index.push(nums(args)?),
        _ => return Err(Problem::bad("unexpected statement shape")),
    }
    Ok(())
}

fn attr(f: &mut Frame, name: &str, stmt: &Stmt<'_, '_>, span: Span) -> Res<()> {
    match f {
        Frame::Library(x) => library_attr(x, name, stmt, span),
        Frame::Template(x) => template_attr(x, name, stmt),
        Frame::Cell(x) => cell_attr(x, name, stmt),
        Frame::Pin(x) => pin_attr(x, name, stmt, span),
        Frame::Bus(x) => bus_attr(x, name, stmt, span),
        Frame::Type(x) => type_attr(x, name, stmt),
        Frame::Seq(x) => seq_attr(x, name, stmt),
        Frame::TestPin(x) => test_pin_attr(x, name, stmt),
        Frame::TestCell(_) | Frame::OutputCurrent(..) | Frame::VectorGroup(..) => {
            Err(Problem::bad("unexpected statement shape"))
        }
        Frame::PgCurrent(_) => Err(Problem::bad(
            "only the `pg_current` group of a `leakage_current` group has attributes",
        )),
        Frame::Timing(x) => timing_attr(x, name, stmt),
        Frame::Table(_, x) | Frame::PowerTable(_, x) => table_attr(x, name, stmt),
        Frame::Leakage(x) => leakage_attr(x, name, stmt),
        Frame::InternalPower(x) => internal_power_attr(x, name, stmt),
        Frame::MinPulseWidth(x) => min_pulse_width_attr(x, name, stmt),
        Frame::MinPeriod(x) => min_period_attr(x, name, stmt),
        Frame::WireLoad(x) => wire_load_attr(x, name, stmt),
        Frame::WireLoadSelection(x) => wire_load_selection_attr(x, name, stmt),
        Frame::OperatingConditions(x) => operating_conditions_attr(x, name, stmt),
        Frame::PowerSupply(x) => power_supply_attr(x, name, stmt, span),
        Frame::VoltageStateRangeList(x) => voltage_state_range_attr(x, name, stmt, span),
        Frame::PgCurrentTemplate(x) => pg_current_template_attr(x, name, stmt),
        Frame::RetentionCondition(x) => retention_condition_attr(x, name, stmt),
        Frame::DcCurrent(x) => dc_current_attr(x, name, stmt),
        Frame::OutputCurrentTemplate(x) => output_current_template_attr(x, name, stmt),
        Frame::BaseCurves(x) => base_curves_attr(x, name, stmt),
        Frame::CompactLutTemplate(x) => compact_lut_template_attr(x, name, stmt),
        Frame::Vector(owner, x) => vector_attr(*owner, x, name, stmt, span),
        Frame::DcCurrentTemplate(x) => dc_current_template_attr(x, name, stmt),
        Frame::Ccsn(_, x) => ccsn_stage_attr(x, name, stmt),
        Frame::DynamicCurrent(x) => dynamic_current_attr(x, name, stmt),
        Frame::SwitchingGroup(x) => switching_group_attr(x, name, stmt),
        Frame::CompactCcsPower(x) => compact_ccs_power_attr(x, name, stmt),
        Frame::IntrinsicParasitic(x) => intrinsic_parasitic_attr(x, name, stmt),
        Frame::IntrinsicCapacitance(x) => intrinsic_capacitance_attr(x, name, stmt),
        Frame::IntrinsicResistance(x) => intrinsic_resistance_attr(x, name, stmt),
        Frame::TotalCapacitance(x) => match name {
            "value" => set_once(&mut x.value, num(simple(stmt)?)?),
            _ => Err(Problem::bad("unexpected statement shape")),
        },
        Frame::LutValues(x) => lut_values_attr(x, name, stmt),
        Frame::LeakageCurrent(x) => leakage_current_attr(x, name, stmt),
        Frame::LeakagePgCurrent(x) => match name {
            "value" => set_once(&mut x.value, num(simple(stmt)?)?),
            _ => Err(Problem::bad("unexpected statement shape")),
        },
        Frame::GateLeakage(x) => gate_leakage_attr(x, name, stmt),
        Frame::CompactCcs(_, x) => compact_ccs_attr(x, name, stmt),
        Frame::ReceiverCapacitance(x) => receiver_capacitance_attr(x, name, stmt),
        Frame::ReceiverTable(_, x) => receiver_table_attr(x, name, stmt),
        Frame::OcvTableTemplate(x) => ocv_table_template_attr(x, name, stmt),
        Frame::OcvDerate(_) => Err(Problem::bad("unexpected statement shape")),
        Frame::OcvFactors(x) => ocv_factors_attr(x, name, stmt),
        Frame::OcvTable(_, x) => ocv_table_attr(x, name, stmt),
        Frame::PgPin(x) => {
            let v = simple(stmt)?;
            match name {
                "pg_type" => x.pg_type = text(v)?,
                "voltage_name" => x.voltage_name = Some(text(v)?),
                "is_pad" => x.is_pad = boolean(v)?,
                "pg_function" => x.pg_function = Some(spanned(v)?),
                "switch_function" => x.switch_function = Some(spanned(v)?),
                "related_bias_pin" => x.related_bias_pin = Some(spanned(v)?),
                "std_cell_main_rail" => x.std_cell_main_rail = Some(boolean(v)?),
                "direction" => x.direction = Some(spanned(v)?),
                "permit_power_down" => x.permit_power_down = Some(boolean(v)?),
                _ => return Err(Problem::bad("unexpected statement shape")),
            }
            Ok(())
        }
        Frame::InputVoltage(x) => {
            let v = Some(num(simple(stmt)?)?);
            match name {
                "vil" => x.vil = v,
                "vih" => x.vih = v,
                "vimin" => x.vimin = v,
                "vimax" => x.vimax = v,
                _ => return Err(Problem::bad("unexpected statement shape")),
            }
            Ok(())
        }
        Frame::OutputVoltage(x) => {
            let v = Some(num(simple(stmt)?)?);
            match name {
                "vol" => x.vol = v,
                "voh" => x.voh = v,
                "vomin" => x.vomin = v,
                "vomax" => x.vomax = v,
                _ => return Err(Problem::bad("unexpected statement shape")),
            }
            Ok(())
        }
    }
}

/// The 40 variation tables of a timing group: the group name, the statistic and the nominal table.
const OCV_TABLES: &[(&str, OcvStat, OcvArc)] = &[
    ("ocv_sigma_cell_rise", OcvStat::Sigma, OcvArc::CellRise),
    ("ocv_sigma_cell_fall", OcvStat::Sigma, OcvArc::CellFall),
    (
        "ocv_sigma_rise_transition",
        OcvStat::Sigma,
        OcvArc::RiseTransition,
    ),
    (
        "ocv_sigma_fall_transition",
        OcvStat::Sigma,
        OcvArc::FallTransition,
    ),
    (
        "ocv_sigma_rise_constraint",
        OcvStat::Sigma,
        OcvArc::RiseConstraint,
    ),
    (
        "ocv_sigma_fall_constraint",
        OcvStat::Sigma,
        OcvArc::FallConstraint,
    ),
    (
        "ocv_sigma_retaining_rise",
        OcvStat::Sigma,
        OcvArc::RetainingRise,
    ),
    (
        "ocv_sigma_retaining_fall",
        OcvStat::Sigma,
        OcvArc::RetainingFall,
    ),
    (
        "ocv_sigma_retain_rise_slew",
        OcvStat::Sigma,
        OcvArc::RetainRiseSlew,
    ),
    (
        "ocv_sigma_retain_fall_slew",
        OcvStat::Sigma,
        OcvArc::RetainFallSlew,
    ),
    (
        "ocv_mean_shift_cell_rise",
        OcvStat::MeanShift,
        OcvArc::CellRise,
    ),
    (
        "ocv_mean_shift_cell_fall",
        OcvStat::MeanShift,
        OcvArc::CellFall,
    ),
    (
        "ocv_mean_shift_rise_transition",
        OcvStat::MeanShift,
        OcvArc::RiseTransition,
    ),
    (
        "ocv_mean_shift_fall_transition",
        OcvStat::MeanShift,
        OcvArc::FallTransition,
    ),
    (
        "ocv_mean_shift_rise_constraint",
        OcvStat::MeanShift,
        OcvArc::RiseConstraint,
    ),
    (
        "ocv_mean_shift_fall_constraint",
        OcvStat::MeanShift,
        OcvArc::FallConstraint,
    ),
    (
        "ocv_mean_shift_retaining_rise",
        OcvStat::MeanShift,
        OcvArc::RetainingRise,
    ),
    (
        "ocv_mean_shift_retaining_fall",
        OcvStat::MeanShift,
        OcvArc::RetainingFall,
    ),
    (
        "ocv_mean_shift_retain_rise_slew",
        OcvStat::MeanShift,
        OcvArc::RetainRiseSlew,
    ),
    (
        "ocv_mean_shift_retain_fall_slew",
        OcvStat::MeanShift,
        OcvArc::RetainFallSlew,
    ),
    (
        "ocv_skewness_cell_rise",
        OcvStat::Skewness,
        OcvArc::CellRise,
    ),
    (
        "ocv_skewness_cell_fall",
        OcvStat::Skewness,
        OcvArc::CellFall,
    ),
    (
        "ocv_skewness_rise_transition",
        OcvStat::Skewness,
        OcvArc::RiseTransition,
    ),
    (
        "ocv_skewness_fall_transition",
        OcvStat::Skewness,
        OcvArc::FallTransition,
    ),
    (
        "ocv_skewness_rise_constraint",
        OcvStat::Skewness,
        OcvArc::RiseConstraint,
    ),
    (
        "ocv_skewness_fall_constraint",
        OcvStat::Skewness,
        OcvArc::FallConstraint,
    ),
    (
        "ocv_skewness_retaining_rise",
        OcvStat::Skewness,
        OcvArc::RetainingRise,
    ),
    (
        "ocv_skewness_retaining_fall",
        OcvStat::Skewness,
        OcvArc::RetainingFall,
    ),
    (
        "ocv_skewness_retain_rise_slew",
        OcvStat::Skewness,
        OcvArc::RetainRiseSlew,
    ),
    (
        "ocv_skewness_retain_fall_slew",
        OcvStat::Skewness,
        OcvArc::RetainFallSlew,
    ),
    ("ocv_std_dev_cell_rise", OcvStat::StdDev, OcvArc::CellRise),
    ("ocv_std_dev_cell_fall", OcvStat::StdDev, OcvArc::CellFall),
    (
        "ocv_std_dev_rise_transition",
        OcvStat::StdDev,
        OcvArc::RiseTransition,
    ),
    (
        "ocv_std_dev_fall_transition",
        OcvStat::StdDev,
        OcvArc::FallTransition,
    ),
    (
        "ocv_std_dev_rise_constraint",
        OcvStat::StdDev,
        OcvArc::RiseConstraint,
    ),
    (
        "ocv_std_dev_fall_constraint",
        OcvStat::StdDev,
        OcvArc::FallConstraint,
    ),
    (
        "ocv_std_dev_retaining_rise",
        OcvStat::StdDev,
        OcvArc::RetainingRise,
    ),
    (
        "ocv_std_dev_retaining_fall",
        OcvStat::StdDev,
        OcvArc::RetainingFall,
    ),
    (
        "ocv_std_dev_retain_rise_slew",
        OcvStat::StdDev,
        OcvArc::RetainRiseSlew,
    ),
    (
        "ocv_std_dev_retain_fall_slew",
        OcvStat::StdDev,
        OcvArc::RetainFallSlew,
    ),
];

fn ocv_table(name: &str) -> Option<&'static (&'static str, OcvStat, OcvArc)> {
    OCV_TABLES.iter().find(|t| t.0 == name)
}

fn ocv_variable(v: &Value<'_>) -> Res<OcvVariable> {
    match text(v)?.as_str() {
        "path_depth" => Ok(OcvVariable::PathDepth),
        "path_distance" => Ok(OcvVariable::PathDistance),
        w => Err(Problem::bad(format!(
            "`{w}` is not `path_depth` or `path_distance`"
        ))),
    }
}

fn ocv_table_template_attr(t: &mut OcvTableTemplate, name: &str, stmt: &Stmt<'_, '_>) -> Res<()> {
    match name {
        "variable_1" => set_once(&mut t.variable_1, ocv_variable(simple(stmt)?)?),
        "variable_2" => set_once(&mut t.variable_2, ocv_variable(simple(stmt)?)?),
        "index_1" => set_once(&mut t.index_1, nums(complex(stmt)?)?),
        "index_2" => set_once(&mut t.index_2, nums(complex(stmt)?)?),
        _ => Err(Problem::bad("unexpected statement shape")),
    }
}

fn ocv_factors_attr(f: &mut OcvDerateFactors, name: &str, stmt: &Stmt<'_, '_>) -> Res<()> {
    match name {
        "rf_type" => {
            let v = simple(stmt)?;
            let w = match text(v)?.as_str() {
                "rise" => OcvRf::Rise,
                "fall" => OcvRf::Fall,
                "rise_and_fall" => OcvRf::RiseAndFall,
                w => {
                    return Err(Problem::bad(format!(
                        "`{w}` is not `rise`, `fall` or `rise_and_fall`"
                    )));
                }
            };
            set_once(&mut f.rf_type, w)
        }
        "derate_type" => {
            let v = simple(stmt)?;
            let w = match text(v)?.as_str() {
                "early" => OcvDerateType::Early,
                "late" => OcvDerateType::Late,
                w => {
                    return Err(Problem::bad(format!("`{w}` is not `early` or `late`")));
                }
            };
            set_once(&mut f.derate_type, w)
        }
        "path_type" => {
            let v = simple(stmt)?;
            let w = match text(v)?.as_str() {
                "clock" => OcvPath::Clock,
                "data" => OcvPath::Data,
                "clock_and_data" => OcvPath::ClockAndData,
                w => {
                    return Err(Problem::bad(format!(
                        "`{w}` is not `clock`, `data` or `clock_and_data`"
                    )));
                }
            };
            set_once(&mut f.path_type, w)
        }
        "index_1" => set_once(&mut f.index_1, nums(complex(stmt)?)?),
        "index_2" => set_once(&mut f.index_2, nums(complex(stmt)?)?),
        "values" => {
            f.values.extend(nums(complex(stmt)?)?);
            Ok(())
        }
        _ => Err(Problem::bad("unexpected statement shape")),
    }
}

fn ocv_table_attr(t: &mut OcvTable, name: &str, stmt: &Stmt<'_, '_>) -> Res<()> {
    if name == "sigma_type" {
        let v = simple(stmt)?;
        let w = match text(v)?.as_str() {
            "early" => SigmaType::Early,
            "late" => SigmaType::Late,
            "early_and_late" => SigmaType::EarlyAndLate,
            w => {
                return Err(Problem::bad(format!(
                    "`{w}` is not `early`, `late` or `early_and_late`"
                )));
            }
        };
        return set_once(
            &mut t.sigma_type,
            Spanned {
                value: w,
                span: v.span,
            },
        );
    }
    table_attr(&mut t.table, name, stmt)
}

fn table_kind(name: &str) -> Option<TableKind> {
    Some(match name {
        "cell_rise" => TableKind::CellRise,
        "cell_fall" => TableKind::CellFall,
        "rise_transition" => TableKind::RiseTransition,
        "fall_transition" => TableKind::FallTransition,
        "rise_constraint" => TableKind::RiseConstraint,
        "fall_constraint" => TableKind::FallConstraint,
        _ => return None,
    })
}

/// Records in `c` an ignored group `name` that says the cell has a state.
fn record_state(c: &mut Cell, name: &str) {
    match name {
        "statetable" => c.has_statetable = true,
        "ff_bank" | "latch_bank" | "memory" => c.has_state_group = true,
        _ => {}
    }
}

/// Opens a supported group inside `context`.
#[allow(clippy::too_many_lines, reason = "one arm per group the reader builds")]
fn open(context: &str, name: &str, args: &[Value<'_>], span: Span) -> Res<Frame> {
    let empty_pin = |name: String| Pin {
        name,
        direction: None,
        capacitance: None,
        rise_capacitance: None,
        fall_capacitance: None,
        max_transition: None,
        max_capacitance: None,
        max_fanout: None,
        fanout_load: None,
        clock: false,
        clock_gate_clock_pin: None,
        clock_gate_enable_pin: None,
        clock_gate_test_pin: None,
        clock_gate_obs_pin: None,
        clock_gate_out_pin: None,
        function: None,
        signal_type: None,
        three_state: None,
        comb_inputs: None,
        is_pad: false,
        drive_current: None,
        related_power_pin: None,
        related_ground_pin: None,
        input_voltage: None,
        output_voltage: None,
        thresholds: PinThresholds::default(),
        related_bias_pin: None,
        power_down_function: None,
        pg_function: None,
        switch_function: None,
        isolation_cell_enable_pin: None,
        isolation_cell_data_pin: None,
        isolation_enable_condition: None,
        level_shifter_enable_pin: None,
        level_shifter_data_pin: None,
        input_voltage_range: None,
        output_voltage_range: None,
        input_signal_level: None,
        output_signal_level: None,
        always_on: None,
        retention_pin: None,
        save_action: None,
        restore_action: None,
        std_cell_main_rail: None,
        antenna_diode_type: None,
        power_gating_pin: None,
        permit_power_down: None,
        alive_during_power_up: None,
        alive_during_partial_power_down: None,
        timing: Vec::new(),
        internal_power: Vec::new(),
        min_pulse_width: Vec::new(),
        minimum_period: Vec::new(),
        receiver_capacitance: Vec::new(),
        ccsn_first_stage: Vec::new(),
        ccsn_last_stage: Vec::new(),
        span,
    };
    let no_args = |args: &[Value<'_>]| {
        if args.is_empty() {
            Ok(())
        } else {
            Err(Problem::bad("expected no argument"))
        }
    };
    let opt_arg = |args: &[Value<'_>]| match args {
        [] => Ok(None),
        [a] => Ok(Some(text(a)?)),
        _ => Err(Problem::bad("expected at most one argument")),
    };
    Ok(match (context, name) {
        ("library", "output_current_template") => {
            Frame::OutputCurrentTemplate(OutputCurrentTemplate {
                name: one_arg(args)?,
                variables: Vec::new(),
                index: Vec::new(),
                span,
            })
        }
        ("library", "base_curves") => Frame::BaseCurves(BaseCurves {
            name: one_arg(args)?,
            curve_type: Vec::new(),
            curve_x: None,
            curve_y: Vec::new(),
            span,
        }),
        ("library", "compact_lut_template") => Frame::CompactLutTemplate(CompactLutTemplate {
            name: one_arg(args)?,
            base_curves_group: None,
            variables: Vec::new(),
            index_1: None,
            index_2: None,
            index_3: None,
            span,
        }),
        ("timing", "output_current_rise" | "output_current_fall") => Frame::OutputCurrent(
            name == "output_current_rise",
            OutputCurrent {
                name: opt_arg(args)?,
                vectors: Vec::new(),
                span,
            },
        ),
        (
            "output_current_rise"
            | "output_current_fall"
            | "output_voltage_rise"
            | "output_voltage_fall"
            | "propagated_noise_low"
            | "propagated_noise_high"
            | "pg_current",
            "vector",
        ) => Frame::Vector(
            match context {
                "output_current_rise"
                | "output_current_fall"
                | "output_voltage_rise"
                | "output_voltage_fall" => VectorOwner::Driver,
                "pg_current" => VectorOwner::PgCurrent,
                _ => VectorOwner::Noise,
            },
            CurrentVector {
                template: opt_arg(args)?,
                reference_time: None,
                index_1: None,
                index_2: None,
                index_3: None,
                index_4: None,
                index_output: None,
                values: Vec::new(),
                span,
            },
        ),
        ("library", "ocv_table_template") => Frame::OcvTableTemplate(OcvTableTemplate {
            name: one_arg(args)?,
            variable_1: None,
            variable_2: None,
            index_1: None,
            index_2: None,
            span,
        }),
        ("library" | "cell", "ocv_derate") => Frame::OcvDerate(OcvDerate {
            name: one_arg(args)?,
            factors: Vec::new(),
            span,
        }),
        ("ocv_derate", "ocv_derate_factors") => Frame::OcvFactors(OcvDerateFactors {
            template: one_arg(args)?,
            rf_type: None,
            derate_type: None,
            path_type: None,
            index_1: None,
            index_2: None,
            values: Vec::new(),
            span,
        }),
        ("timing", _) if ocv_table(name).is_some() => {
            let &(group, stat, arc) =
                ocv_table(name).ok_or_else(|| Problem::bad("not a table group"))?;
            Frame::OcvTable(
                group,
                OcvTable {
                    stat,
                    arc,
                    sigma_type: None,
                    table: Table {
                        template: one_arg(args)?,
                        index: Vec::new(),
                        values: Vec::new(),
                        span,
                    },
                },
            )
        }
        ("library", "dc_current_template") => Frame::DcCurrentTemplate(DcCurrentTemplate {
            name: one_arg(args)?,
            variables: Vec::new(),
            index: Vec::new(),
            span,
        }),
        ("pin" | "timing", "ccsn_first_stage") | ("pin" | "bus" | "timing", "ccsn_last_stage") => {
            no_args(args)?;
            Frame::Ccsn(
                if name == "ccsn_first_stage" {
                    "ccsn_first_stage"
                } else {
                    "ccsn_last_stage"
                },
                CcsnStage {
                    is_needed: None,
                    is_inverting: None,
                    is_pass_gate: None,
                    stage_type: None,
                    miller_cap_rise: None,
                    miller_cap_fall: None,
                    related_ccb_node: None,
                    when: None,
                    mode: None,
                    input_signal_level: None,
                    output_signal_level: None,
                    dc_current: None,
                    output_voltage_rise: None,
                    output_voltage_fall: None,
                    propagated_noise_low: None,
                    propagated_noise_high: None,
                    span,
                },
            )
        }
        ("ccsn_first_stage" | "ccsn_last_stage", "dc_current") => Frame::PowerTable(
            "dc_current",
            Table {
                template: one_arg(args)?,
                index: Vec::new(),
                values: Vec::new(),
                span,
            },
        ),
        (
            "ccsn_first_stage" | "ccsn_last_stage",
            "output_voltage_rise"
            | "output_voltage_fall"
            | "propagated_noise_low"
            | "propagated_noise_high",
        ) => {
            no_args(args)?;
            Frame::VectorGroup(
                match name {
                    "output_voltage_rise" => "output_voltage_rise",
                    "output_voltage_fall" => "output_voltage_fall",
                    "propagated_noise_low" => "propagated_noise_low",
                    _ => "propagated_noise_high",
                },
                VectorGroup {
                    vectors: Vec::new(),
                    span,
                },
            )
        }
        ("cell", "dynamic_current") => {
            no_args(args)?;
            Frame::DynamicCurrent(DynamicCurrent {
                when: None,
                related_inputs: None,
                related_outputs: None,
                typical_capacitances: None,
                switching_groups: Vec::new(),
                span,
            })
        }
        ("dynamic_current", "switching_group") => {
            no_args(args)?;
            Frame::SwitchingGroup(SwitchingGroup {
                input_switching_condition: None,
                output_switching_condition: Vec::new(),
                min_input_switching_count: None,
                max_input_switching_count: None,
                pg_currents: Vec::new(),
                span,
            })
        }
        ("switching_group", "pg_current") => Frame::PgCurrent(PgCurrent {
            pg_pin: one_arg(args)?,
            vectors: Vec::new(),
            compact_ccs_power: Vec::new(),
            span,
        }),
        ("pg_current", "compact_ccs_power") => Frame::CompactCcsPower(CompactCcsPower {
            template: one_arg(args)?,
            base_curves_group: None,
            index_output: None,
            index_1: None,
            index_2: None,
            index_3: None,
            index_4: None,
            values: Vec::new(),
            span,
        }),
        ("cell", "intrinsic_parasitic") => {
            no_args(args)?;
            Frame::IntrinsicParasitic(IntrinsicParasitic {
                when: None,
                reference_pg_pin: None,
                mode: None,
                intrinsic_capacitance: Vec::new(),
                intrinsic_resistance: Vec::new(),
                total_capacitance: Vec::new(),
                span,
            })
        }
        ("intrinsic_parasitic", "intrinsic_capacitance") => {
            Frame::IntrinsicCapacitance(IntrinsicCapacitance {
                pg_pin: one_arg(args)?,
                value: None,
                reference_pg_pin: None,
                lut_values: None,
                span,
            })
        }
        ("intrinsic_parasitic", "intrinsic_resistance") => {
            Frame::IntrinsicResistance(IntrinsicResistance {
                pg_pin: one_arg(args)?,
                related_output: None,
                value: None,
                reference_pg_pin: None,
                lut_values: None,
                span,
            })
        }
        ("intrinsic_parasitic", "total_capacitance") => Frame::TotalCapacitance(TotalCapacitance {
            pg_pin: one_arg(args)?,
            value: None,
            span,
        }),
        ("intrinsic_capacitance" | "intrinsic_resistance", "lut_values") => {
            Frame::LutValues(LutValues {
                template: one_arg(args)?,
                index_1: None,
                values: Vec::new(),
                span,
            })
        }
        ("cell", "leakage_current") => {
            no_args(args)?;
            Frame::LeakageCurrent(LeakageCurrent {
                when: None,
                value: None,
                mode: None,
                pg_currents: Vec::new(),
                gate_leakage: Vec::new(),
                span,
            })
        }
        ("leakage_current", "pg_current") => Frame::LeakagePgCurrent(LeakagePgCurrent {
            pg_pin: one_arg(args)?,
            value: None,
            span,
        }),
        ("leakage_current", "gate_leakage") => Frame::GateLeakage(GateLeakage {
            pin: one_arg(args)?,
            input_low_value: None,
            input_high_value: None,
            zero_value: None,
            one_value: None,
            span,
        }),
        (
            "timing",
            "compact_ccs_rise"
            | "compact_ccs_fall"
            | "compact_ccs_retain_rise"
            | "compact_ccs_retain_fall",
        ) => Frame::CompactCcs(
            match name {
                "compact_ccs_rise" => "compact_ccs_rise",
                "compact_ccs_fall" => "compact_ccs_fall",
                "compact_ccs_retain_rise" => "compact_ccs_retain_rise",
                _ => "compact_ccs_retain_fall",
            },
            CompactCcs {
                template: one_arg(args)?,
                base_curves_group: None,
                index_1: None,
                index_2: None,
                index_3: None,
                values: Vec::new(),
                span,
            },
        ),
        ("pin" | "bus" | "bundle" | "timing", "receiver_capacitance") => {
            no_args(args)?;
            Frame::ReceiverCapacitance(ReceiverCapacitance {
                when: None,
                char_when: None,
                char_when_rise: None,
                char_when_fall: None,
                mode: None,
                tables: ReceiverTables::default(),
                span,
            })
        }
        (
            "timing" | "receiver_capacitance",
            "receiver_capacitance1_rise"
            | "receiver_capacitance1_fall"
            | "receiver_capacitance2_rise"
            | "receiver_capacitance2_fall",
        ) => Frame::ReceiverTable(
            match name {
                "receiver_capacitance1_rise" => "receiver_capacitance1_rise",
                "receiver_capacitance1_fall" => "receiver_capacitance1_fall",
                "receiver_capacitance2_rise" => "receiver_capacitance2_rise",
                _ => "receiver_capacitance2_fall",
            },
            ReceiverTable {
                template: opt_arg(args)?,
                index_1: None,
                index_2: None,
                values: Vec::new(),
                span,
            },
        ),
        ("library" | "cell", "type") => Frame::Type(BusType {
            name: one_arg(args)?,
            base_type: None,
            data_type: None,
            bit_width: None,
            bit_from: None,
            bit_to: None,
            downto: None,
            span,
        }),
        ("cell", "bus" | "bundle") => Frame::Bus(Bus {
            kind: if name == "bus" {
                BusKind::Bus
            } else {
                BusKind::Bundle
            },
            attrs: empty_pin(one_arg(args)?),
            bus_type: None,
            members: Vec::new(),
            pins: Vec::new(),
            span,
        }),
        ("library", "lu_table_template") => Frame::Template(Template {
            power: false,
            name: one_arg(args)?,
            variables: Vec::new(),
            index: Vec::new(),
            span,
        }),
        ("library", "power_lut_template") => Frame::Template(Template {
            power: true,
            name: one_arg(args)?,
            variables: Vec::new(),
            index: Vec::new(),
            span,
        }),
        ("cell", "leakage_power") => Frame::Leakage(LeakageBuild {
            mode: false,
            when: None,
            value: None,
            related_pg_pin: None,
            span,
        }),
        ("pin", "min_pulse_width") => {
            no_args(args)?;
            Frame::MinPulseWidth(MinPulseWidth {
                constraint_high: None,
                constraint_low: None,
                when: None,
                sdf_cond: None,
                span,
            })
        }
        ("pin", "minimum_period") => {
            no_args(args)?;
            Frame::MinPeriod(MinPeriod {
                constraint: None,
                when: None,
                sdf_cond: None,
                span,
            })
        }
        ("pin" | "bus" | "bundle", "internal_power") => Frame::InternalPower(InternalPower {
            related_pin: Vec::new(),
            when: None,
            related_pg_pin: None,
            rise: None,
            fall: None,
            power: None,
            span,
        }),
        ("internal_power", "rise_power" | "fall_power" | "power") => Frame::PowerTable(
            match name {
                "rise_power" => "rise_power",
                "fall_power" => "fall_power",
                _ => "power",
            },
            Table {
                template: one_arg(args)?,
                index: Vec::new(),
                values: Vec::new(),
                span,
            },
        ),
        ("library", "wire_load") => Frame::WireLoad(WireLoad {
            name: one_arg(args)?,
            area: None,
            capacitance: None,
            resistance: None,
            slope: None,
            fanout_length: Vec::new(),
            span,
        }),
        ("library", "input_voltage") => Frame::InputVoltage(InputVoltage {
            name: one_arg(args)?,
            vil: None,
            vih: None,
            vimin: None,
            vimax: None,
            span,
        }),
        ("library", "output_voltage") => Frame::OutputVoltage(OutputVoltage {
            name: one_arg(args)?,
            vol: None,
            voh: None,
            vomin: None,
            vomax: None,
            span,
        }),
        ("library", "wire_load_selection") => Frame::WireLoadSelection(WireLoadSelection {
            name: one_arg(args)?,
            ranges: Vec::new(),
            span,
        }),
        ("library", "operating_conditions") => Frame::OperatingConditions(OperatingConditions {
            name: one_arg(args)?,
            process: None,
            temperature: None,
            voltage: None,
            tree_type: None,
            process_label: None,
            calc_mode: None,
            span,
        }),
        ("library", "power_supply") => {
            no_args(args)?;
            Frame::PowerSupply(PowerSupply {
                default_power_rail: None,
                power_rails: Vec::new(),
                span,
            })
        }
        ("library", "voltage_state_range_list") => {
            Frame::VoltageStateRangeList(VoltageStateRangeList {
                name: one_arg(args)?,
                ranges: Vec::new(),
                span,
            })
        }
        ("library", "pg_current_template") => Frame::PgCurrentTemplate(PgCurrentTemplate {
            name: one_arg(args)?,
            variables: Vec::new(),
            index: Vec::new(),
            span,
        }),
        ("cell", "retention_condition") => {
            no_args(args)?;
            Frame::RetentionCondition(RetentionCondition {
                power_down_function: None,
                required_condition: None,
                span,
            })
        }
        ("cell", "dc_current") => Frame::DcCurrent(DcCurrent {
            related_switch_pin: None,
            related_pg_pin: None,
            related_internal_pg_pin: None,
            table: Table {
                template: one_arg(args)?,
                index: Vec::new(),
                values: Vec::new(),
                span,
            },
            span,
        }),
        ("library", "cell") => Frame::Cell(Cell {
            name: one_arg(args)?,
            area: None,
            footprint: None,
            dont_use: false,
            clock_gating_integrated_cell: None,
            is_clock_gating_cell: None,
            is_isolation_cell: false,
            is_clock_isolation_cell: false,
            is_level_shifter: false,
            level_shifter_type: None,
            always_on: false,
            retention_cell: None,
            switch_cell_type: None,
            pad_cell: false,
            is_filler_cell: false,
            dont_touch: false,
            pad_slots: Vec::new(),
            cell_leakage_power: None,
            leakage: Vec::new(),
            pins: Vec::new(),
            bus_naming_style: None,
            types: Vec::new(),
            buses: Vec::new(),
            pg_pins: Vec::new(),
            seq: None,
            has_statetable: false,
            has_state_group: false,
            test_cell: None,
            input_voltage_range: None,
            output_voltage_range: None,
            retention_condition: None,
            power_cell_type: None,
            power_gating_cell: None,
            is_macro_cell: None,
            is_decap_cell: None,
            is_tap_cell: None,
            antenna_diode_type: None,
            dc_current: Vec::new(),
            dynamic_current: Vec::new(),
            intrinsic_parasitic: Vec::new(),
            leakage_current: Vec::new(),
            ocv_derates: Vec::new(),
            ocv_derate_group: None,
            ocv_derate_distance_group: None,
            ocv_arc_depth: None,
            span,
        }),
        ("cell", "test_cell") => Frame::TestCell(TestCell {
            ff: None,
            pins: Vec::new(),
            span,
        }),
        ("test_cell", "pin") => Frame::TestPin(TestPin {
            name: one_arg(args)?,
            direction: None,
            function: None,
            signal_type: None,
            span,
        }),
        ("cell" | "bus" | "bundle", "pin") => Frame::Pin(empty_pin(one_arg(args)?)),
        ("cell", "pg_pin") => Frame::PgPin(PgPin {
            name: one_arg(args)?,
            pg_type: String::new(),
            voltage_name: None,
            is_pad: false,
            pg_function: None,
            switch_function: None,
            related_bias_pin: None,
            std_cell_main_rail: None,
            direction: None,
            permit_power_down: None,
            span,
        }),
        ("cell", "ff" | "latch") | ("test_cell", "ff") => {
            let [a, b] = args else {
                return Err(Problem::bad("expected two state variable names"));
            };
            Frame::Seq(Seq {
                kind: if name == "ff" {
                    SeqKind::Ff
                } else {
                    SeqKind::Latch
                },
                state: (text(a)?, text(b)?),
                clocked_on: None,
                next_state: None,
                clear: None,
                preset: None,
                clocked_on_also: None,
                clear_preset_var1: None,
                clear_preset_var2: None,
                power_down_function: None,
                span,
            })
        }
        ("pin" | "bus" | "bundle", "timing") => Frame::Timing(Timing {
            related_pin: Vec::new(),
            timing_type: None,
            timing_sense: None,
            when: None,
            tables: Vec::new(),
            output_current_rise: None,
            output_current_fall: None,
            compact_ccs_rise: None,
            compact_ccs_fall: None,
            compact_ccs_retain_rise: None,
            compact_ccs_retain_fall: None,
            receiver_tables: ReceiverTables::default(),
            receiver_capacitance: Vec::new(),
            ccsn_first_stage: Vec::new(),
            ccsn_last_stage: Vec::new(),
            ocv_tables: Vec::new(),
            ocv_arc_depth: None,
            sdf_cond: None,
            sdf_cond_start: None,
            sdf_cond_end: None,
            sdf_edges: None,
            span,
        }),
        ("timing", _) => {
            let kind = table_kind(name).ok_or_else(|| Problem::bad("not a table group"))?;
            Frame::Table(
                kind,
                Table {
                    template: one_arg(args)?,
                    index: Vec::new(),
                    values: Vec::new(),
                    span,
                },
            )
        }
        _ => {
            return Err(Problem::bad(format!(
                "`{name}` is an attribute, not a group"
            )));
        }
    })
}

struct Reader {
    /// The file being scanned: the main file, or the include being read.
    file: String,
    diags: Vec<Diagnostic>,
    /// The folded notes of the file being scanned; each file has its own, so a note names the
    /// file of its first statement.
    tally: Tally,
    /// The tallies of the included files that are read, one per path (a file included twice
    /// has one tally), in the order the files were first opened. A span in a tally is in the
    /// offsets of its own file.
    done: Vec<(String, Tally)>,
    /// The path the read was given, the file of every span below the base of the first include.
    main: String,
    /// The offset the next included file starts at: the length of the main file and of the
    /// included files opened so far (see [`Include::base`]).
    next_base: u64,
    /// The length of the main file.
    main_len: u64,
    /// The included files opened, in order.
    includes: Vec<Include>,
    /// An `include_file` statement the loop has not served yet: the name and the statement.
    pending: Option<(String, Span)>,
    stack: Vec<Frame>,
    /// The user-defined attributes of the `define (attribute, group, type)` statements read so
    /// far: the attribute and the group it is used in (Reference Manual R-2020.09, p36).
    defines: Vec<(String, String)>,
    /// Groups left open inside a skipped group.
    skip: usize,
    lib: Option<Library>,
    /// A top-level error stops the read.
    halt: bool,
}

impl Reader {
    fn new(file: &str) -> Self {
        Reader {
            file: file.to_owned(),
            diags: Vec::new(),
            tally: Tally::new(),
            done: Vec::new(),
            main: file.to_owned(),
            next_base: 0,
            main_len: 0,
            includes: Vec::new(),
            pending: None,
            stack: Vec::new(),
            defines: Vec::new(),
            skip: 0,
            lib: None,
            halt: false,
        }
    }

    /// The location of a span of the model: the file it lies in and the span in that file.
    fn at(&self, span: Span) -> craft_api::diag::Location {
        match locate(&self.includes, span) {
            Some((inc, local)) => local.loc(&inc.path),
            None => span.loc(&self.main),
        }
    }

    /// A span of the model in the offsets of its own file, for a tally.
    fn local(&self, span: Span) -> Span {
        locate(&self.includes, span).map_or(span, |(_, local)| local)
    }

    fn error(&mut self, code: Code, msg: String, span: Span) {
        let at = self.at(span);
        self.diags.push(Diagnostic::new(code, msg).at(at));
    }

    fn problem(&mut self, name: &str, p: Problem, span: Span) {
        self.error(p.code, format!("`{name}`: {}", p.why), span);
    }

    fn top_level(&mut self, span: Span) {
        let msg = if self.lib.is_some() {
            "unexpected statement after the `library` group"
        } else {
            "expected a `library` group"
        };
        self.error(LIB0001, msg.to_owned(), span);
        self.halt = true;
    }

    fn start(&mut self, name: &[u8], args: &[Value<'_>], span: Span) {
        let name = String::from_utf8_lossy(name);
        let at = self.local(span);
        let Some(parent) = self.stack.last() else {
            if self.lib.is_none() && name == "library" {
                match one_arg(args) {
                    Ok(n) => self.stack.push(Frame::Library(Library {
                        name: n,
                        time_unit: None,
                        capacitive_load_unit: None,
                        delay_model: None,
                        thresholds: Thresholds::default(),
                        default_max_transition: None,
                        default_max_capacitance: None,
                        default_max_fanout: None,
                        default_fanout_load: None,
                        templates: Vec::new(),
                        bus_naming_style: None,
                        types: Vec::new(),
                        cells: Vec::new(),
                        wire_loads: Vec::new(),
                        default_wire_load: None,
                        default_wire_load_mode: None,
                        wire_load_selections: Vec::new(),
                        pulling_resistance_unit: None,
                        voltage_unit: None,
                        current_unit: None,
                        nom_voltage: None,
                        nom_temperature: None,
                        default_cell_leakage_power: None,
                        leakage_power_unit: None,
                        cell_areas: Vec::new(),
                        voltage_maps: Vec::new(),
                        input_voltages: Vec::new(),
                        output_voltages: Vec::new(),
                        operating_conditions: Vec::new(),
                        default_operating_conditions: None,
                        power_supply: None,
                        voltage_state_range_lists: Vec::new(),
                        pg_current_templates: Vec::new(),
                        output_current_templates: Vec::new(),
                        base_curves: Vec::new(),
                        compact_lut_templates: Vec::new(),
                        dc_current_templates: Vec::new(),
                        ocv_table_templates: Vec::new(),
                        ocv_derates: Vec::new(),
                        default_ocv_derate_group: None,
                        default_ocv_derate_distance_group: None,
                        ocv_arc_depth: None,
                        includes: Vec::new(),
                        span,
                    })),
                    Err(p) => {
                        self.problem("library", p, span);
                        self.halt = true;
                    }
                }
            } else if self.lib.is_none()
                && constructs::find("top", &name).is_some_and(|c| c.support == Support::Error)
            {
                self.error(
                    LIB0010,
                    format!(
                        "`{name}` is a physical library: the reader reads `library` groups only"
                    ),
                    span,
                );
                self.halt = true;
            } else {
                self.top_level(span);
            }
            return;
        };
        let ctx = parent.context();
        match constructs::find(ctx, &name).map(|c| c.support) {
            None => {
                self.tally.unknown(LIB0006, ctx, &name, at);
                self.skip = 1;
            }
            Some(Support::Ignored | Support::Warned) => {
                let note = constructs::find(ctx, &name).map_or("", |c| c.note);
                self.tally.ignored(LIB0005, ctx, &name, at, note);
                if let Some(Frame::Cell(c)) = self.stack.last_mut() {
                    record_state(c, &name);
                }
                self.skip = 1;
            }
            Some(Support::Error) => {
                let note = constructs::find(ctx, &name).map_or("", |c| c.note);
                self.error(LIB0004, format!("`{name}` is not supported: {note}"), span);
                self.skip = 1;
            }
            Some(Support::Supported) => match open(ctx, &name, args, span) {
                Ok(f) => self.stack.push(f),
                Err(p) => {
                    self.problem(&name, p, span);
                    self.skip = 1;
                }
            },
        }
    }

    #[allow(
        clippy::too_many_lines,
        reason = "one arm for each pair of parent and child group"
    )]
    fn end(&mut self, span: Span) {
        let Some(mut frame) = self.stack.pop() else {
            return;
        };
        frame.set_end(span.end);
        if let Frame::Table(_, t) | Frame::PowerTable(_, t) = &frame {
            self.check_table(t);
        }
        if let Frame::DcCurrent(d) = &frame {
            self.check_table(&d.table);
        }
        match &frame {
            Frame::BaseCurves(b) => {
                if let Some(x) = &b.curve_x
                    && let Some(y) = b.curve_y.iter().find(|y| y.values.len() != x.len())
                {
                    self.error(
                        LIB0009,
                        format!(
                            "curve {} has {} values but `curve_x` has {}",
                            y.id,
                            y.values.len(),
                            x.len()
                        ),
                        b.span,
                    );
                }
            }
            Frame::Vector(_, v) => self.check_shape(
                &[
                    v.index_1.as_ref(),
                    v.index_2.as_ref(),
                    v.index_3.as_ref(),
                    v.index_4.as_ref(),
                ],
                v.values.len(),
                v.span,
            ),
            Frame::LutValues(l) => {
                self.check_shape(&[l.index_1.as_ref()], l.values.len(), l.span);
            }
            Frame::OcvTable(_, t) => self.check_table(&t.table),
            Frame::OcvTableTemplate(t) => {
                if t.variable_1.is_none() {
                    self.error(
                        LIB0018,
                        format!("`ocv_table_template` `{}` has no `variable_1`", t.name),
                        t.span,
                    );
                }
                if let (Some(v1), Some(v2)) = (t.variable_1, t.variable_2)
                    && v1 == v2
                {
                    let word = match v1 {
                        OcvVariable::PathDepth => "path_depth",
                        OcvVariable::PathDistance => "path_distance",
                    };
                    self.error(
                        LIB0024,
                        format!(
                            "`ocv_table_template` `{}` gives `{word}` as `variable_1` and as \
                             `variable_2`",
                            t.name
                        ),
                        t.span,
                    );
                }
            }
            Frame::OcvDerate(d) => {
                if d.factors.is_empty() {
                    self.error(
                        LIB0018,
                        format!(
                            "`ocv_derate` `{}` has no `ocv_derate_factors` group",
                            d.name
                        ),
                        d.span,
                    );
                }
            }
            Frame::OcvFactors(f) => {
                for (missing, what) in [
                    (f.rf_type.is_none(), "rf_type"),
                    (f.derate_type.is_none(), "derate_type"),
                    (f.path_type.is_none(), "path_type"),
                ] {
                    if missing {
                        self.error(
                            LIB0018,
                            format!("`ocv_derate_factors` `{}` has no `{what}`", f.template),
                            f.span,
                        );
                    }
                }
                self.check_shape(
                    &[f.index_1.as_ref(), f.index_2.as_ref()],
                    f.values.len(),
                    f.span,
                );
            }
            Frame::CompactCcsPower(c) => {
                // The last index that is given in a row holds the names of the curve
                // parameters; every row is one combination of the numbers before it.
                let given: Vec<&IndexList> = [&c.index_1, &c.index_2, &c.index_3, &c.index_4]
                    .into_iter()
                    .map_while(Option::as_ref)
                    .collect();
                if let Some(pos) = given
                    .iter()
                    .position(|i| matches!(i, IndexList::Names(_)))
                    .filter(|p| p + 1 != given.len())
                {
                    let at = c.span;
                    self.error(
                        LIB0007,
                        format!(
                            "`index_{}` names curve parameters but another index follows it",
                            pos + 1
                        ),
                        at,
                    );
                }
                if let Some((IndexList::Names(_), numeric)) = given.split_last()
                    && numeric.len() >= 2
                    && let Some(want) = numeric.iter().try_fold(1_usize, |acc, i| match i {
                        IndexList::Numbers(n) => acc.checked_mul(n.len()),
                        IndexList::Names(_) => None,
                    })
                    && c.values.len() != want
                {
                    let at = c.span;
                    self.error(
                        LIB0009,
                        format!(
                            "`values` has {} rows but the indices need {want}",
                            c.values.len()
                        ),
                        at,
                    );
                }
            }
            Frame::ReceiverTable(_, t) => self.check_shape(
                &[t.index_1.as_ref(), t.index_2.as_ref()],
                t.values.len(),
                t.span,
            ),
            Frame::CompactCcs(_, c) => {
                // The parameter names of `index_3` are the columns of a row.
                if let (Some(a), Some(b), Some(p)) = (&c.index_1, &c.index_2, &c.index_3) {
                    if let Some(row) = c.values.iter().find(|r| r.len() != p.len()) {
                        self.error(
                            LIB0009,
                            format!(
                                "a row has {} values but `index_3` names {} parameters",
                                row.len(),
                                p.len()
                            ),
                            c.span,
                        );
                    }
                    let got: usize = c.values.iter().map(Vec::len).sum();
                    let want = a
                        .len()
                        .checked_mul(b.len())
                        .and_then(|x| x.checked_mul(p.len()))
                        .unwrap_or(NO_PRODUCT);
                    self.shape_error(got, want, c.span);
                }
            }
            _ => {}
        }
        let Some(parent) = self.stack.last_mut() else {
            if let Frame::Library(l) = frame {
                if l.delay_model.is_none() {
                    // Reference Manual R-2020.09, p24, delay_model: absent means table_lookup.
                    self.diags.push(
                        Diagnostic::new(
                            LIB0011,
                            "no `delay_model` attribute: `table_lookup` applies, the default of \
                             the Liberty Reference Manual R-2020.09 (p24)"
                                .to_owned(),
                        )
                        .at(self.at(l.span)),
                    );
                }
                self.lib = Some(l);
            }
            return;
        };
        match (parent, frame) {
            (Frame::Library(l), Frame::Template(t)) => l.templates.push(t),
            (Frame::Library(l), Frame::Type(t)) => l.types.push(t),
            (Frame::Cell(c), Frame::Type(t)) => c.types.push(t),
            (Frame::Cell(c), Frame::Bus(b)) => c.buses.push(b),
            (Frame::Bus(b), Frame::Pin(p)) => b.pins.push(p),
            (Frame::Bus(b), Frame::Timing(t)) => b.attrs.timing.push(t),
            (Frame::Bus(b), Frame::InternalPower(g)) => b.attrs.internal_power.push(g),
            (Frame::Library(l), Frame::Cell(c)) => l.cells.push(c),
            (Frame::Library(l), Frame::WireLoad(w)) => l.wire_loads.push(w),
            (Frame::Library(l), Frame::WireLoadSelection(w)) => l.wire_load_selections.push(w),
            (Frame::Library(l), Frame::InputVoltage(v)) => l.input_voltages.push(v),
            (Frame::Library(l), Frame::OutputVoltage(v)) => l.output_voltages.push(v),
            (Frame::Cell(c), Frame::Pin(p)) => c.pins.push(p),
            (Frame::Library(l), Frame::OperatingConditions(o)) => l.operating_conditions.push(o),
            (Frame::Library(l), Frame::VoltageStateRangeList(v)) => {
                l.voltage_state_range_lists.push(v);
            }
            (Frame::Library(l), Frame::PgCurrentTemplate(t)) => l.pg_current_templates.push(t),
            (Frame::Library(l), Frame::OutputCurrentTemplate(t)) => {
                l.output_current_templates.push(t);
            }
            (Frame::Library(l), Frame::BaseCurves(b)) => l.base_curves.push(b),
            (Frame::Library(l), Frame::CompactLutTemplate(t)) => l.compact_lut_templates.push(t),
            (Frame::OutputCurrent(_, o), Frame::Vector(_, v)) => o.vectors.push(v),
            (Frame::Library(l), Frame::DcCurrentTemplate(t)) => l.dc_current_templates.push(t),
            (Frame::Library(l), Frame::OcvTableTemplate(t)) => l.ocv_table_templates.push(t),
            (Frame::Library(l), Frame::OcvDerate(d)) => l.ocv_derates.push(d),
            (Frame::Cell(c), Frame::OcvDerate(d)) => c.ocv_derates.push(d),
            (Frame::OcvDerate(d), Frame::OcvFactors(f)) => d.factors.push(f),
            (Frame::Timing(t), Frame::OcvTable(_, o)) => t.ocv_tables.push(o),
            (Frame::VectorGroup(_, g), Frame::Vector(_, v)) => g.vectors.push(v),
            (Frame::PgCurrent(p), Frame::Vector(_, v)) => p.vectors.push(v),
            (Frame::PgCurrent(p), Frame::CompactCcsPower(c)) => p.compact_ccs_power.push(c),
            (Frame::SwitchingGroup(g), Frame::PgCurrent(p)) => g.pg_currents.push(p),
            (Frame::DynamicCurrent(d), Frame::SwitchingGroup(g)) => d.switching_groups.push(g),
            (Frame::Cell(c), Frame::DynamicCurrent(d)) => c.dynamic_current.push(d),
            (Frame::Cell(c), Frame::IntrinsicParasitic(p)) => c.intrinsic_parasitic.push(p),
            (Frame::IntrinsicParasitic(p), Frame::IntrinsicCapacitance(c)) => {
                p.intrinsic_capacitance.push(c);
            }
            (Frame::IntrinsicParasitic(p), Frame::IntrinsicResistance(r)) => {
                p.intrinsic_resistance.push(r);
            }
            (Frame::IntrinsicParasitic(p), Frame::TotalCapacitance(t)) => {
                p.total_capacitance.push(t);
            }
            (Frame::IntrinsicCapacitance(c), Frame::LutValues(l)) => {
                if c.lut_values.is_some() {
                    let at = l.span;
                    self.error(
                        LIB0007,
                        "an `intrinsic_capacitance` group can have only one `lut_values` group"
                            .to_owned(),
                        at,
                    );
                } else {
                    c.lut_values = Some(l);
                }
            }
            (Frame::IntrinsicResistance(r), Frame::LutValues(l)) => {
                if r.lut_values.is_some() {
                    let at = l.span;
                    self.error(
                        LIB0007,
                        "an `intrinsic_resistance` group can have only one `lut_values` group"
                            .to_owned(),
                        at,
                    );
                } else {
                    r.lut_values = Some(l);
                }
            }
            (Frame::Cell(c), Frame::LeakageCurrent(l)) => c.leakage_current.push(l),
            (Frame::LeakageCurrent(l), Frame::LeakagePgCurrent(p)) => l.pg_currents.push(p),
            (Frame::LeakageCurrent(l), Frame::GateLeakage(g)) => l.gate_leakage.push(g),
            (Frame::Pin(p), Frame::Ccsn("ccsn_first_stage", s)) => p.ccsn_first_stage.push(s),
            (Frame::Pin(p), Frame::Ccsn(_, s)) => p.ccsn_last_stage.push(s),
            (Frame::Bus(b), Frame::Ccsn(_, s)) => b.attrs.ccsn_last_stage.push(s),
            (Frame::Timing(t), Frame::Ccsn("ccsn_first_stage", s)) => t.ccsn_first_stage.push(s),
            (Frame::Timing(t), Frame::Ccsn(_, s)) => t.ccsn_last_stage.push(s),
            (Frame::Ccsn(s, g), Frame::PowerTable(_, t)) => {
                let s: &'static str = s;
                if g.dc_current.is_some() {
                    let at = t.span;
                    self.error(
                        LIB0007,
                        format!("a `{s}` group can have only one `dc_current` group"),
                        at,
                    );
                } else {
                    g.dc_current = Some(t);
                }
            }
            (Frame::Ccsn(s, g), Frame::VectorGroup(name, v)) => {
                let s: &'static str = s;
                let slot = match name {
                    "output_voltage_rise" => &mut g.output_voltage_rise,
                    "output_voltage_fall" => &mut g.output_voltage_fall,
                    "propagated_noise_low" => &mut g.propagated_noise_low,
                    _ => &mut g.propagated_noise_high,
                };
                if slot.is_some() {
                    let at = v.span;
                    self.error(
                        LIB0007,
                        format!("a `{s}` group can have only one `{name}` group"),
                        at,
                    );
                } else {
                    *slot = Some(v);
                }
            }
            (parent, child @ (Frame::Vector(..) | Frame::CompactCcsPower(_))) => {
                // A `pg_current` group of a `leakage_current` group shares its context with the
                // one of a `switching_group`.
                let (what, at) = match &child {
                    Frame::Vector(_, v) => ("vector", v.span),
                    Frame::CompactCcsPower(c) => ("compact_ccs_power", c.span),
                    _ => return,
                };
                let owner = parent.context();
                self.error(
                    LIB0007,
                    format!("`{what}` is not a group of this `{owner}` group"),
                    at,
                );
            }
            (Frame::Timing(t), Frame::OutputCurrent(rise, o)) => {
                let (slot, name) = if rise {
                    (&mut t.output_current_rise, "output_current_rise")
                } else {
                    (&mut t.output_current_fall, "output_current_fall")
                };
                if slot.is_some() {
                    let at = o.span;
                    self.error(
                        LIB0007,
                        format!("a `timing` group can have only one `{name}` group"),
                        at,
                    );
                } else {
                    *slot = Some(o);
                }
            }
            (Frame::Timing(t), Frame::CompactCcs(name, c)) => {
                let slot = match name {
                    "compact_ccs_rise" => &mut t.compact_ccs_rise,
                    "compact_ccs_fall" => &mut t.compact_ccs_fall,
                    "compact_ccs_retain_rise" => &mut t.compact_ccs_retain_rise,
                    _ => &mut t.compact_ccs_retain_fall,
                };
                if slot.is_some() {
                    let at = c.span;
                    self.error(
                        LIB0007,
                        format!("a `timing` group can have only one `{name}` group"),
                        at,
                    );
                } else {
                    *slot = Some(c);
                }
            }
            (Frame::Pin(p), Frame::ReceiverCapacitance(r)) => p.receiver_capacitance.push(r),
            (Frame::Bus(b), Frame::ReceiverCapacitance(r)) => b.attrs.receiver_capacitance.push(r),
            (Frame::Timing(t), Frame::ReceiverCapacitance(r)) => t.receiver_capacitance.push(r),
            (Frame::Timing(t), Frame::ReceiverTable(name, tb)) => {
                let owner = "timing";
                let slot = receiver_slot(&mut t.receiver_tables, name);
                if slot.is_some() {
                    let at = tb.span;
                    self.error(
                        LIB0007,
                        format!("a `{owner}` group can have only one `{name}` group"),
                        at,
                    );
                } else {
                    *slot = Some(tb);
                }
            }
            (Frame::ReceiverCapacitance(r), Frame::ReceiverTable(name, tb)) => {
                let slot = receiver_slot(&mut r.tables, name);
                if slot.is_some() {
                    let at = tb.span;
                    self.error(
                        LIB0007,
                        format!("a `receiver_capacitance` group can have only one `{name}` group"),
                        at,
                    );
                } else {
                    *slot = Some(tb);
                }
            }
            (Frame::Library(l), Frame::PowerSupply(p)) => {
                if l.power_supply.is_some() {
                    let at = p.span;
                    self.error(
                        LIB0007,
                        "a library can have only one `power_supply` group".to_owned(),
                        at,
                    );
                } else {
                    l.power_supply = Some(p);
                }
            }
            (Frame::Cell(c), Frame::RetentionCondition(r)) => {
                if c.retention_condition.is_some() {
                    let at = r.span;
                    self.error(
                        LIB0007,
                        "a cell can have only one `retention_condition` group".to_owned(),
                        at,
                    );
                } else {
                    c.retention_condition = Some(r);
                }
            }
            (Frame::Cell(c), Frame::DcCurrent(d)) => c.dc_current.push(d),
            (Frame::Cell(c), Frame::PgPin(p)) => c.pg_pins.push(p),
            (Frame::Cell(c), Frame::Seq(s)) => {
                if c.seq.is_some() {
                    let at = s.span;
                    self.error(
                        LIB0007,
                        "a cell can have only one `ff` or `latch` group".to_owned(),
                        at,
                    );
                } else {
                    c.seq = Some(s);
                }
            }
            (Frame::Cell(c), Frame::TestCell(t)) => {
                if c.test_cell.is_some() {
                    let at = t.span;
                    self.error(
                        LIB0007,
                        "a cell can have only one `test_cell` group".to_owned(),
                        at,
                    );
                } else {
                    c.test_cell = Some(t);
                }
            }
            (Frame::TestCell(t), Frame::Seq(s)) => {
                if t.ff.is_some() {
                    let at = s.span;
                    self.error(
                        LIB0007,
                        "a `test_cell` group can have only one `ff` group".to_owned(),
                        at,
                    );
                } else {
                    t.ff = Some(s);
                }
            }
            (Frame::TestCell(t), Frame::TestPin(p)) => {
                if t.pins.iter().any(|q| q.name == p.name) {
                    let at = p.span;
                    self.error(
                        LIB0007,
                        format!("a `test_cell` group has the pin `{}` twice", p.name),
                        at,
                    );
                } else {
                    t.pins.push(p);
                }
            }
            (Frame::Pin(p), Frame::Timing(t)) => p.timing.push(t),
            (Frame::Timing(t), Frame::Table(k, tb)) => t.tables.push((k, tb)),
            (Frame::Pin(p), Frame::InternalPower(g)) => p.internal_power.push(g),
            (Frame::Pin(p), Frame::MinPulseWidth(g)) => p.min_pulse_width.push(g),
            (Frame::Pin(p), Frame::MinPeriod(g)) => p.minimum_period.push(g),
            (Frame::Cell(c), Frame::Leakage(g)) => match g.value {
                Some(value) => c.leakage.push(LeakageGroup {
                    has_mode: g.mode,
                    when: g.when,
                    value,
                    related_pg_pin: g.related_pg_pin,
                }),
                None => self.error(
                    LIB0015,
                    "a `leakage_power` group needs a `value`".to_owned(),
                    g.span,
                ),
            },
            (Frame::InternalPower(g), Frame::PowerTable(kind, tb)) => {
                let slot = match kind {
                    "rise_power" => &mut g.rise,
                    "fall_power" => &mut g.fall,
                    _ => &mut g.power,
                };
                if slot.is_some() {
                    let at = tb.span;
                    self.error(
                        LIB0016,
                        format!("`{kind}` is given twice in one `internal_power` group"),
                        at,
                    );
                } else {
                    *slot = Some(tb);
                }
            }
            _ => {}
        }
    }

    /// Checks the number of values against the product of the indices a group gives itself;
    /// a group with none takes its axes from its template and is checked later.
    fn check_shape(&mut self, index: &[Option<&Vec<Num>>], values: usize, span: Span) {
        if index.iter().all(Option::is_none) {
            return;
        }
        let want = index
            .iter()
            .flatten()
            .try_fold(1_usize, |acc, i| acc.checked_mul(i.len()))
            .unwrap_or(NO_PRODUCT);
        self.shape_error(values, want, span);
    }

    fn shape_error(&mut self, got: usize, want: usize, span: Span) {
        if got != want {
            self.error(
                LIB0009,
                format!("table has {got} values but its indices need {want}"),
                span,
            );
        }
    }

    fn check_table(&mut self, t: &Table) {
        if t.index.is_empty() {
            return;
        }
        let product = t
            .index
            .iter()
            .try_fold(1_usize, |acc, i| acc.checked_mul(i.len()))
            .unwrap_or(NO_PRODUCT);
        if product != t.values.len() {
            self.error(
                LIB0009,
                format!(
                    "table has {} values but its indices need {}",
                    t.values.len(),
                    product
                ),
                t.span,
            );
        }
    }

    /// Reads [`COMB_INPUTS`], the one user-defined attribute that is ours, into the open `pin` or
    /// `bus` group. False in any other group.
    fn comb_inputs(&mut self, stmt: &Stmt<'_, '_>, span: Span) -> bool {
        let slot = match self.stack.last_mut() {
            Some(Frame::Pin(p)) => &mut p.comb_inputs,
            Some(Frame::Bus(b)) if b.kind == BusKind::Bus => &mut b.attrs.comb_inputs,
            _ => return false,
        };
        let read = match simple(stmt).and_then(spanned) {
            Ok(_) if slot.is_some() => Err(Problem::bad("given twice in one group")),
            Ok(v) => {
                *slot = Some(v);
                Ok(())
            }
            Err(e) => Err(e),
        };
        if let Err(p) = read {
            self.problem(COMB_INPUTS, p, span);
        }
        true
    }

    fn statement(&mut self, name: &[u8], stmt: &Stmt<'_, '_>, span: Span) {
        let name = String::from_utf8_lossy(name);
        let at = self.local(span);
        // `include_file` is served by the loop that owns the scanner (`run`); anywhere but a
        // `library` or `cell` group it is an unknown construct like any other.
        if name == "include_file"
            && matches!(self.stack.last(), Some(Frame::Library(_) | Frame::Cell(_)))
        {
            match stmt {
                Stmt::Complex(args) => match one_arg(args) {
                    Ok(file) => self.pending = Some((file, span)),
                    Err(p) => self.problem(&name, p, span),
                },
                Stmt::Simple(_) => self.problem(
                    &name,
                    Problem::bad("expected one file name in parentheses: `include_file (name);`"),
                    span,
                ),
            }
            return;
        }
        // A cell attribute named by a `define_cell_area` of the library is a resource count.
        let define = match (self.stack.last(), self.stack.first()) {
            (Some(Frame::Cell(_)), Some(Frame::Library(l))) => l
                .cell_areas
                .iter()
                .find(|d| d.name == *name)
                .map(|d| d.resource.clone()),
            _ => None,
        };
        if let Some(resource) = define {
            if resource == "pad_slots" {
                match simple(stmt).and_then(num) {
                    Ok(_)
                        if matches!(self.stack.last(), Some(Frame::Cell(c))
                            if c.pad_slots.iter().any(|b| b.name == *name)) =>
                    {
                        self.problem(&name, Problem::bad("given twice in one cell"), span);
                    }
                    Ok(value) => {
                        if let Some(Frame::Cell(c)) = self.stack.last_mut() {
                            c.pad_slots.push(PadSlots {
                                name: name.to_string(),
                                value,
                                span,
                            });
                        }
                    }
                    Err(p) => self.problem(&name, p, span),
                }
            } else {
                self.tally.ignored(
                    LIB0005,
                    "cell",
                    &name,
                    at,
                    "cell area resource other than pad slots lost",
                );
            }
            return;
        }
        // A `define (attribute, group, type)` names an attribute of the file's own for a group.
        if &*name == "define"
            && matches!(self.stack.last(), Some(Frame::Library(_)))
            && let Stmt::Complex([a, g, _]) = stmt
            && let (Ok(a), Ok(g)) = (text(a), text(g))
        {
            self.defines.push((a, g));
        }
        let Some(top) = self.stack.last_mut() else {
            self.top_level(span);
            return;
        };
        let ctx = top.context();
        match constructs::find(ctx, &name).map(|c| c.support) {
            None if self.defines.iter().any(|(a, g)| a == &*name && g == ctx) => {
                if name == COMB_INPUTS && self.comb_inputs(stmt, span) {
                    return;
                }
                self.tally
                    .ignored(LIB0005, ctx, &name, at, "user-defined attribute lost");
            }
            None => self.tally.unknown(LIB0006, ctx, &name, at),
            Some(Support::Ignored | Support::Warned) => {
                let note = constructs::find(ctx, &name).map_or("", |c| c.note);
                self.tally.ignored(LIB0005, ctx, &name, at, note);
            }
            Some(Support::Error) => {
                let note = constructs::find(ctx, &name).map_or("", |c| c.note);
                self.error(LIB0004, format!("`{name}` is not supported: {note}"), span);
            }
            Some(Support::Supported) => {
                if let Err(p) = attr(top, &name, stmt, span) {
                    self.problem(&name, p, span);
                }
            }
        }
    }

    fn event(&mut self, e: Event<'_>) {
        match e {
            Event::GroupStart { name, args, span } => {
                if self.skip > 0 {
                    self.skip += 1;
                } else {
                    self.start(name, &args, span);
                }
            }
            Event::GroupEnd { span } => {
                if self.skip > 0 {
                    self.skip -= 1;
                } else {
                    self.end(span);
                }
            }
            Event::Simple { name, value, span } => {
                if self.skip == 0 {
                    self.statement(name, &Stmt::Simple(&value), span);
                }
            }
            Event::Complex { name, args, span } => {
                if self.skip == 0 {
                    self.statement(name, &Stmt::Complex(&args), span);
                }
            }
        }
    }
}

/// Moves a span of a file that starts at `base` into the offsets of the model.
fn shift_span(s: Span, base: u32) -> Span {
    Span {
        start: s.start + u64::from(base),
        end: s.end + u64::from(base),
    }
}

fn shift_values(vs: Vec<Value<'_>>, base: u32) -> Vec<Value<'_>> {
    vs.into_iter().map(|v| shift_value(v, base)).collect()
}

fn shift_value(v: Value<'_>, base: u32) -> Value<'_> {
    Value {
        kind: v.kind,
        span: shift_span(v.span, base),
    }
}

/// Moves every span of an event into the offsets of the model. The sum cannot overflow: the
/// reader checks `base` plus the length of the file before it reads the file (`LIB0025`).
fn shift_event(e: Event<'_>, base: u32) -> Event<'_> {
    if base == 0 {
        return e;
    }
    match e {
        Event::GroupStart { name, args, span } => Event::GroupStart {
            name,
            args: shift_values(args, base),
            span: shift_span(span, base),
        },
        Event::GroupEnd { span } => Event::GroupEnd {
            span: shift_span(span, base),
        },
        Event::Simple { name, value, span } => Event::Simple {
            name,
            value: shift_value(value, base),
            span: shift_span(span, base),
        },
        Event::Complex { name, args, span } => Event::Complex {
            name,
            args: shift_values(args, base),
            span: shift_span(span, base),
        },
    }
}

impl Reader {
    /// Scans `src`, the text of `file`, and feeds the events to the reader. `chain` holds the
    /// files being read, the main file first; `includes` is `None` for a read without a
    /// resolver.
    fn run(
        &mut self,
        src: &[u8],
        file: &str,
        base: u32,
        mut includes: Option<&mut dyn Includes>,
        chain: &mut Vec<String>,
    ) {
        let is_included = chain.len() > 1;
        let outer_file = std::mem::replace(&mut self.file, file.to_owned());
        // A file included again goes on with its tally, so its notes are folded per path.
        let slot = is_included.then(|| {
            self.done
                .iter()
                .position(|(p, _)| p == file)
                .unwrap_or_else(|| {
                    self.done.push((file.to_owned(), Tally::new()));
                    self.done.len() - 1
                })
        });
        let outer_tally = slot.map(|i| {
            let mine = std::mem::take(&mut self.done[i].1);
            std::mem::replace(&mut self.tally, mine)
        });
        for ev in Scanner::new(src, file) {
            match ev {
                Ok(e) => self.event(shift_event(e, base)),
                Err(d) => {
                    self.diags.push(d);
                    self.halt = true;
                }
            }
            if let Some((name, span)) = self.pending.take() {
                let inc = includes.as_deref_mut().map(|i| i as &mut dyn Includes);
                self.include(&name, span, inc, chain);
            }
            if self.halt {
                break;
            }
        }
        if let (Some(i), Some(outer)) = (slot, outer_tally) {
            self.done[i].1 = std::mem::replace(&mut self.tally, outer);
        }
        self.file = outer_file;
    }

    /// Reads the file of an `include_file` statement at this place.
    fn include(
        &mut self,
        name: &str,
        span: Span,
        includes: Option<&mut dyn Includes>,
        chain: &mut Vec<String>,
    ) {
        let from = self.file.clone();
        let Some(includes) = includes else {
            self.error(
                LIB0022,
                format!("`include_file ({name})` in `{from}`: this read has no resolver for include files"),
                span,
            );
            return;
        };
        // The main file is not an include: an included file has a longer chain.
        if chain.len() > 1 {
            self.error(
                LIB0026,
                format!(
                    "`include_file ({name})` in `{from}`: an included file cannot include a file \
                     (`{from}` is included by `{}`)",
                    chain[chain.len() - 2]
                ),
                span,
            );
            return;
        }
        if self.includes.len() >= MAX_INCLUDES {
            self.error(
                LIB0023,
                format!(
                    "`include_file ({name})` in `{from}`: a read opens at most {MAX_INCLUDES} include files"
                ),
                span,
            );
            self.halt = true;
            return;
        }
        let (path, text) = match includes.open(std::path::Path::new(&from), name) {
            Ok(opened) => opened,
            Err(why) => {
                self.error(
                    LIB0019,
                    format!("cannot open include file `{name}` of `{from}`: {why}"),
                    span,
                );
                return;
            }
        };
        let path = path.display().to_string();
        if chain.contains(&path) {
            let mut names = chain.clone();
            names.push(path);
            self.error(
                LIB0020,
                format!(
                    "include cycle: {} (`include_file ({name})` in `{from}`)",
                    names.join(" -> ")
                ),
                span,
            );
            return;
        }
        let len = u64::try_from(text.len()).unwrap_or(u64::MAX);
        let base = self.next_base;
        if self.next_base - self.main_len + len > MAX_INCLUDE_BYTES
            || base + len > u64::from(u32::MAX)
        {
            self.error(
                LIB0025,
                format!(
                    "`include_file ({name})` in `{from}`: the included text of a read is at \
                     most {MAX_INCLUDE_BYTES} bytes, and it and the main file together at most \
                     {}; `{path}` has {len} bytes",
                    u32::MAX
                ),
                span,
            );
            self.halt = true;
            return;
        }
        // Checked above: `base` plus `len` fits in a `u32`.
        let base32 = u32::try_from(base).unwrap_or(u32::MAX);
        self.includes.push(Include {
            name: name.to_owned(),
            path: path.clone(),
            from,
            span,
            base: base32,
            len: u32::try_from(len).unwrap_or(u32::MAX),
        });
        self.next_base += len;
        chain.push(path.clone());
        self.run(text.as_bytes(), &path, base32, Some(includes), chain);
        chain.pop();
    }
}

/// Reads a Liberty file. An `include_file` statement is an error (`LIB0022`): use
/// [`read_with`] to give the reader a resolver.
///
/// # Errors
///
/// Returns the error diagnostics (and any warnings) when the file cannot be read: a syntax
/// error, a rejected construct (`LIB0004`), a bad value (`LIB0007`) or a bad table
/// (`LIB0009`).
pub fn read(src: &[u8], file: &str) -> ReadResult<Library> {
    read_all(src, file, None)
}

/// Reads a Liberty file and the files of its `include_file` statements, which `includes`
/// opens (User Guide Volume 1, R-2020.09, p31). The statements of an included file are read
/// as if they stood at the `include_file` statement. A diagnostic of an included file names
/// that file and a span in it; `Library::includes` lists the files opened. An included
/// file cannot include a file (`LIB0026`), a file that includes the main file is `LIB0020`, a file that cannot be
/// opened is `LIB0019`, and one read opens at most 4096 files (`LIB0023`).
///
/// # Errors
///
/// As [`read`], and the include codes above.
pub fn read_with(src: &[u8], file: &str, includes: &mut dyn Includes) -> ReadResult<Library> {
    read_all(src, file, Some(includes))
}

fn read_all(src: &[u8], file: &str, includes: Option<&mut dyn Includes>) -> ReadResult<Library> {
    let mut r = Reader::new(file);
    r.main_len = u64::try_from(src.len()).unwrap_or(u64::MAX);
    r.next_base = r.main_len;
    r.run(src, file, 0, includes, &mut vec![file.to_owned()]);
    let lib = r.lib.take();
    if lib.is_none() && r.diags.is_empty() {
        r.error(
            LIB0001,
            "expected a `library` group".to_owned(),
            Span { start: 0, end: 0 },
        );
    }
    let mut diags = r.diags;
    diags.extend(r.tally.finish(file));
    for (path, tally) in r.done {
        diags.extend(tally.finish(&path));
    }
    match lib {
        Some(mut l)
            if !diags
                .iter()
                .any(|d| d.severity() == craft_api::diag::Severity::Error) =>
        {
            l.includes = r.includes;
            Ok((l, diags))
        }
        _ => Err(diags),
    }
}

#[cfg(test)]
mod tests {
    use craft_api::diag::Severity;

    use super::*;
    use crate::model::TableKind;

    const MINIMAL: &str = r#"
library (tiny) {
  time_unit : "1ns";
  capacitive_load_unit (1, pf);
  delay_model : table_lookup;
  lu_table_template (tmpl_2x2) {
    variable_1 : input_net_transition;
    variable_2 : total_output_net_capacitance;
    index_1 ("0.01, 0.1");
    index_2 ("0.001, 0.01");
  }
  cell (INV_X1) {
    area : 3.75;
    cell_footprint : "inv";
    dont_use : false;
    pin (A) {
      direction : input;
      capacitance : 0.0023;
      clock : "false";
    }
    pin (Y) {
      direction : output;
      function : "!A";
      max_capacitance : 0.1;
      timing () {
        related_pin : "A";
        timing_sense : negative_unate;
        cell_rise (tmpl_2x2) {
          values ("0.1, 0.2", \
                  "0.3, 0.4");
        }
      }
    }
  }
}
"#;

    #[test]
    fn reads_threshold_attributes() {
        let src = "library (l) {\n delay_model : table_lookup;\n input_threshold_pct_rise : 40;\n input_threshold_pct_fall : 60;\n \
            output_threshold_pct_rise : 45;\n output_threshold_pct_fall : 55;\n \
            slew_lower_threshold_pct_rise : 10;\n slew_lower_threshold_pct_fall : 12;\n \
            slew_upper_threshold_pct_rise : 90;\n slew_upper_threshold_pct_fall : 88;\n \
            slew_derate_from_library : 0.5;\n \
            cell (c) { pin (a) { input_threshold_pct_rise : 30; slew_upper_threshold_pct_fall : 70; } } }";
        let (lib, diags) = read(src.as_bytes(), "t.lib").unwrap();
        assert!(diags.is_empty(), "{diags:?}");
        let v = |n: &Option<Spanned<Num>>| n.as_ref().map(|n| n.value.value);
        let t = &lib.thresholds;
        assert_eq!(v(&t.input_rise), Some(40.0));
        assert_eq!(v(&t.input_fall), Some(60.0));
        assert_eq!(v(&t.output_rise), Some(45.0));
        assert_eq!(v(&t.output_fall), Some(55.0));
        assert_eq!(v(&t.slew_lower_rise), Some(10.0));
        assert_eq!(v(&t.slew_lower_fall), Some(12.0));
        assert_eq!(v(&t.slew_upper_rise), Some(90.0));
        assert_eq!(v(&t.slew_upper_fall), Some(88.0));
        assert_eq!(v(&t.slew_derate), Some(0.5));
        let p = &lib.cells[0].pins[0].thresholds;
        assert_eq!(v(&p.input_rise), Some(30.0));
        assert_eq!(v(&p.slew_upper_fall), Some(70.0));
        assert_eq!(v(&p.input_fall), None);
        assert_eq!(v(&p.slew_lower_rise), None);
    }

    #[test]
    fn threshold_that_is_not_a_number_is_lib0007() {
        let src = "library (l) { slew_lower_threshold_pct_rise : high; }";
        let d = read(src.as_bytes(), "t.lib").unwrap_err();
        assert_eq!(d[0].code().as_str(), "LIB0007");
        assert!(
            d[0].message.contains("slew_lower_threshold_pct_rise"),
            "{}",
            d[0].message
        );
    }

    #[test]
    fn reads_minimal_cell() {
        let (lib, diags) = read(MINIMAL.as_bytes(), "t.lib").unwrap();
        assert!(diags.is_empty(), "{diags:?}");
        assert_eq!(lib.name, "tiny");
        assert_eq!(lib.time_unit.as_ref().unwrap().value, "1ns");
        let (cap, unit) = &lib.capacitive_load_unit.as_ref().unwrap().value;
        assert_eq!((&*cap.text, unit.as_str()), ("1", "pf"));
        assert_eq!(lib.delay_model.as_ref().unwrap().value, "table_lookup");
        assert_eq!(lib.templates.len(), 1);
        let tmpl = &lib.templates[0];
        assert_eq!(tmpl.name, "tmpl_2x2");
        assert_eq!(
            tmpl.variables,
            ["input_net_transition", "total_output_net_capacitance"]
        );
        assert_eq!(tmpl.index.len(), 2);
        assert_eq!(&*tmpl.index[1][1].text, "0.01");
        let cell = &lib.cells[0];
        assert_eq!(cell.name, "INV_X1");
        assert_eq!(&*cell.area.as_ref().unwrap().text, "3.75");
        assert_eq!(cell.footprint.as_deref(), Some("inv"));
        assert!(!cell.dont_use);
        assert_eq!(cell.pins.len(), 2);
        assert_eq!(cell.pins[0].direction.as_deref(), Some("input"));
        assert!(!cell.pins[0].clock);
        let out = &cell.pins[1];
        assert_eq!(out.function.as_ref().unwrap().value, "!A");
        let tm = &out.timing[0];
        assert_eq!(tm.related_pin, ["A"]);
        assert_eq!(tm.timing_sense.as_deref(), Some("negative_unate"));
        assert_eq!(tm.tables[0].0, TableKind::CellRise);
        let table = &tm.tables[0].1;
        assert_eq!(table.template, "tmpl_2x2");
        assert_eq!(table.index.len(), 0);
        let vals: Vec<&str> = table.values.iter().map(|n| &*n.text).collect();
        assert_eq!(vals, ["0.1", "0.2", "0.3", "0.4"]);
    }

    #[test]
    #[allow(clippy::many_single_char_names, reason = "short names in a test")]
    fn reads_types_buses_and_bundles() {
        let src = r#"library (l) {
  delay_model : table_lookup;
  bus_naming_style : "%s_%d";
  type (t4) { base_type : array; data_type : bit; bit_width : 4; bit_from : 3; bit_to : 0; downto : true; }
  cell (c) {
    type (t2) { bit_width : 2; }
    bus_naming_style : "%s[%d]";
    bus (d) {
      bus_type : t4;
      direction : input;
      capacitance : 0.5;
      pin (d[1:0]) { capacitance : 0.7; timing () { related_pin : "clk"; } }
      timing () { related_pin : "clk"; timing_type : setup_rising; }
    }
    bundle (g) {
      members (g0, g1);
      direction : output;
    }
  }
}"#;
        let (lib, diags) = read(src.as_bytes(), "t.lib").unwrap();
        assert!(diags.is_empty(), "{diags:?}");
        assert_eq!(lib.bus_naming_style.as_ref().unwrap().value, "%s_%d");
        let t = &lib.types[0];
        assert_eq!(t.name, "t4");
        let n = |v: &Option<Num>| v.as_ref().map(|n| n.value);
        assert_eq!(n(&t.bit_width), Some(4.0));
        assert_eq!(n(&t.bit_from), Some(3.0));
        assert_eq!(n(&t.bit_to), Some(0.0));
        assert_eq!(t.downto, Some(true));
        let c = &lib.cells[0];
        assert_eq!(c.types[0].name, "t2");
        assert_eq!(c.bus_naming_style.as_ref().unwrap().value, "%s[%d]");
        assert_eq!(c.pins.len(), 0);
        let d = &c.buses[0];
        assert_eq!(d.kind, BusKind::Bus);
        assert_eq!(d.attrs.name, "d");
        assert_eq!(d.bus_type.as_ref().unwrap().value, "t4");
        assert_eq!(n(&d.attrs.capacitance), Some(0.5));
        assert_eq!(
            d.attrs.timing[0].timing_type.as_deref(),
            Some("setup_rising")
        );
        assert_eq!(d.pins[0].name, "d[1:0]");
        assert_eq!(n(&d.pins[0].capacitance), Some(0.7));
        assert_eq!(d.pins[0].timing[0].related_pin, ["clk"]);
        let g = &c.buses[1];
        assert_eq!(g.kind, BusKind::Bundle);
        assert_eq!(g.members, ["g0", "g1"]);
        assert_eq!(g.attrs.direction.as_deref(), Some("output"));
    }

    #[test]
    fn bus_takes_pin_rows_and_notes_what_it_drops() {
        let src = "library (l) { delay_model : table_lookup; cell (c) { bus (d) { bus_type : t; internal_node : x; rise_capacitance : 1; } } }";
        let (lib, diags) = read(src.as_bytes(), "t.lib").unwrap();
        assert_eq!(diags.len(), 1, "{diags:?}");
        assert_eq!(diags[0].code(), LIB0005);
        assert!(
            diags[0].message.contains("internal_node"),
            "{}",
            diags[0].message
        );
        let n = lib.cells[0].buses[0].attrs.rise_capacitance.as_ref();
        assert_eq!(n.map(|n| n.value), Some(1.0));
    }

    #[test]
    fn bus_and_bundle_take_internal_power_groups() {
        let src = r#"library (l) { delay_model : table_lookup; cell (c) {
  bus (a) { bus_type : t; direction : input;
    internal_power () { when : "(we)"; rise_power (p) { values ("0.5, 0.6"); } } }
  bundle (g) { members (g0, g1);
    internal_power () { fall_power (p) { values ("0.7"); } } } } }"#;
        let (lib, diags) = read(src.as_bytes(), "t.lib").unwrap();
        assert!(diags.is_empty(), "{diags:?}");
        let c = &lib.cells[0];
        let a = &c.buses[0].attrs.internal_power;
        assert_eq!(a.len(), 1);
        assert_eq!(a[0].when.as_deref(), Some("(we)"));
        assert!(a[0].rise.is_some());
        let g = &c.buses[1].attrs.internal_power;
        assert_eq!(g.len(), 1);
        assert!(g[0].fall.is_some());
    }

    #[test]
    fn error_construct_fails() {
        let src = "library (l) { cell (c) { pin (p) { timing () { intrinsic_rise : 1.0; } } } }";
        let d = read(src.as_bytes(), "t.lib").err().unwrap();
        assert!(d.iter().any(|d| d.code() == LIB0004), "{d:?}");
    }

    #[test]
    fn unknown_construct_warns_once() {
        let src = "library (l) { delay_model : table_lookup; foo : 1 ; foo : 2 ; }";
        let (_, d) = read(src.as_bytes(), "t.lib").unwrap();
        assert_eq!(d.len(), 1);
        assert_eq!(d[0].code(), LIB0006);
        assert_eq!(d[0].severity(), Severity::Warning);
        assert_eq!(d[0].payload["count"], 2);
    }

    #[test]
    fn ignored_group_is_skipped_and_statetable_recorded() {
        let src = "library (l) { delay_model : table_lookup; default_foo : 1; cell (c) { statetable (\"a\", \"b\") { table : \"x\"; } pg_setting_definition (x) { } } }";
        let (lib, d) = read(src.as_bytes(), "t.lib").unwrap();
        assert!(lib.cells[0].has_statetable && !lib.cells[0].has_state_group);
        for group in [
            "ff_bank (IQ, IQN, 2)",
            "latch_bank (IQ, IQN, 2)",
            "memory ()",
        ] {
            let src = format!(
                "library (l) {{ delay_model : table_lookup; cell (c) {{ {group} {{ }} }} }}"
            );
            let (lib, _) = read(src.as_bytes(), "t.lib").unwrap();
            assert!(
                lib.cells[0].has_state_group && !lib.cells[0].has_statetable,
                "{group}"
            );
        }
        assert!(d.iter().all(|d| d.code() == LIB0005), "{d:?}");
        assert_eq!(d.len(), 3);
    }

    #[test]
    fn user_defined_attribute_is_ignored_with_a_note() {
        let src = "library (l) { delay_model : table_lookup; define (flag, pin, string); \
            cell (c) { pin (a) { flag : true; other : 1; } } }";
        let (_, d) = read(src.as_bytes(), "t.lib").unwrap();
        let ignored: Vec<_> = d.iter().filter(|d| d.message.contains("`flag`")).collect();
        assert_eq!(ignored.len(), 1, "{d:?}");
        assert_eq!(ignored[0].code(), LIB0005);
        assert!(
            ignored[0].message.contains("user-defined attribute lost"),
            "{ignored:?}"
        );
        // An attribute that is not defined, or defined for another group, stays unknown.
        let unknown: Vec<_> = d.iter().filter(|d| d.code() == LIB0006).collect();
        assert_eq!(unknown.len(), 1, "{d:?}");
        assert!(unknown[0].message.contains("`other`"), "{unknown:?}");
        let src = "library (l) { delay_model : table_lookup; define (flag, cell, string); \
            cell (c) { pin (a) { flag : true; } } }";
        let (_, d) = read(src.as_bytes(), "t.lib").unwrap();
        assert!(
            d.iter()
                .any(|d| d.code() == LIB0006 && d.message.contains("`flag`")),
            "{d:?}"
        );
    }

    #[test]
    fn the_inputs_of_a_stub_output_are_read_where_the_file_defines_the_attribute() {
        let src = "library (l) { delay_model : table_lookup; define (sc_comb_inputs, pin, string); \
            define (sc_comb_inputs, bus, string); \
            type (t) { base_type : array; data_type : bit; bit_width : 2; bit_from : 1; bit_to : 0; } \
            cell (c) { pin (y) { direction : output; sc_comb_inputs : \"a b\"; } \
            bus (q) { bus_type : t; direction : output; sc_comb_inputs : \"\"; } \
            pin (z) { direction : output; } } }";
        let (lib, d) = read(src.as_bytes(), "t.lib").unwrap();
        // `define` itself is ignored with a note, the attribute is not.
        assert!(!d.iter().any(|d| d.message.contains(COMB_INPUTS)), "{d:?}");
        let c = &lib.cells[0];
        let of = |p: &Pin| p.comb_inputs.as_ref().map(|v| v.value.clone());
        assert_eq!(of(&c.pins[0]).as_deref(), Some("a b"));
        assert_eq!(of(&c.pins[1]), None);
        assert_eq!(of(&c.buses[0].attrs).as_deref(), Some(""));
        // Twice in one group, and without the `define`.
        let twice = src.replace("\"a b\";", "\"a b\"; sc_comb_inputs : \"a\";");
        let d = read(twice.as_bytes(), "t.lib").unwrap_err();
        assert!(d.iter().any(|d| d.code() == LIB0007), "{d:?}");
        let (lib, d) = read(
            src.replace("define (sc_comb_inputs, pin, string);", "")
                .as_bytes(),
            "t.lib",
        )
        .unwrap();
        assert!(
            d.iter()
                .any(|d| d.code() == LIB0006 && d.message.contains(COMB_INPUTS)),
            "{d:?}"
        );
        assert_eq!(of(&lib.cells[0].pins[0]), None);
    }

    #[test]
    fn explicit_table_lookup_reads_without_a_note() {
        let src = "library (l) { delay_model : table_lookup; }";
        let (lib, d) = read(src.as_bytes(), "t.lib").unwrap();
        assert_eq!(lib.delay_model.unwrap().value, "table_lookup");
        assert!(d.is_empty(), "{d:?}");
    }

    #[test]
    fn missing_delay_model_notes_the_published_default() {
        let src = "library (l) { cell (c) { area : 1; } }";
        let (lib, d) = read(src.as_bytes(), "t.lib").unwrap();
        assert!(lib.delay_model.is_none());
        assert_eq!(d.len(), 1, "{d:?}");
        assert_eq!(d[0].code(), LIB0011);
        assert_eq!(d[0].severity(), Severity::Note);
        assert!(
            d[0].message.contains("`table_lookup` applies") && d[0].message.contains("p24"),
            "{}",
            d[0].message
        );
    }

    #[test]
    fn non_table_lookup_delay_model_is_an_error() {
        for model in ["generic_cmos", "polynomial", "piecewise_cmos"] {
            let src = format!("library (l) {{ delay_model : {model}; }}");
            let d = read(src.as_bytes(), "t.lib").err().unwrap();
            let e: Vec<_> = d
                .iter()
                .filter(|d| d.severity() == Severity::Error)
                .collect();
            assert_eq!(e.len(), 1, "{model}: {d:?}");
            assert_eq!(e[0].code(), LIB0012, "{model}");
            assert!(
                e[0].message
                    .contains("only `delay_model : table_lookup` is supported"),
                "{}",
                e[0].message
            );
        }
    }

    #[test]
    fn propagation_tables_are_errors_not_ignored() {
        for g in ["rise_propagation", "fall_propagation"] {
            let src = format!(
                "library (l) {{ delay_model : table_lookup; cell (c) {{ pin (y) {{ timing () {{ \
                 {g} (t) {{ values (\"1, 2\"); }} }} }} }} }}"
            );
            let d = read(src.as_bytes(), "t.lib").err().unwrap();
            let e: Vec<_> = d
                .iter()
                .filter(|d| d.severity() == Severity::Error)
                .collect();
            assert_eq!(e.len(), 1, "{g}: {d:?}");
            assert_eq!(e[0].code(), LIB0004);
            assert!(
                e[0].message.contains(g) && e[0].message.contains("carry the arc delay"),
                "{}",
                e[0].message
            );
        }
    }

    #[test]
    fn clock_gating_attributes_are_read() {
        let src = "library (l) { delay_model : table_lookup; cell (c) { clock_gating_integrated_cell : \"latch_posedge\"; is_clock_gating_cell : true; pin (a) { clock_gate_clock_pin : true; clock_gate_enable_pin : false; clock_gate_test_pin : true; clock_gate_obs_pin : false; clock_gate_out_pin : true; } pin (b) { } } }";
        let (lib, d) = read(src.as_bytes(), "t.lib").unwrap();
        assert!(d.is_empty(), "{d:?}");
        let c = &lib.cells[0];
        assert_eq!(
            c.clock_gating_integrated_cell.as_ref().unwrap().value,
            "latch_posedge"
        );
        assert_eq!(c.is_clock_gating_cell, Some(true));
        let a = &c.pins[0];
        assert_eq!(
            [
                a.clock_gate_clock_pin,
                a.clock_gate_enable_pin,
                a.clock_gate_test_pin,
                a.clock_gate_obs_pin,
                a.clock_gate_out_pin
            ],
            [Some(true), Some(false), Some(true), Some(false), Some(true)]
        );
        // A pin that does not say anything has no role flags, not false ones.
        assert_eq!(c.pins[1].clock_gate_clock_pin, None);
        let bad = "library (l) { cell (c) { is_clock_gating_cell : maybe; } }";
        let d = read(bad.as_bytes(), "t.lib").err().unwrap();
        assert!(d.iter().any(|d| d.code() == LIB0007), "{d:?}");
    }

    #[test]
    fn bad_values_are_reported() {
        let cases = [
            "library (l) { cell (c) { area : abc; } }",
            "library (l) { cell (c) { dont_use : maybe; } }",
            "library (l) { capacitive_load_unit (1); }",
            "library (l) { cell (c) { ff (a) { } } }",
            "library (l) { time_unit (1, 2); }",
        ];
        for s in cases {
            let d = read(s.as_bytes(), "t.lib").err().unwrap();
            assert!(d.iter().any(|d| d.code() == LIB0007), "{s}: {d:?}");
        }
    }

    #[test]
    fn table_value_count_is_checked_against_local_index() {
        let src = "library (l) { cell (c) { pin (p) { timing () { cell_rise (t) { index_1 (\"1,2\"); index_2 (\"1,2,3\"); values (\"1,2,3\", \"4,5,6\", \"7\"); } } } } }";
        let d = read(src.as_bytes(), "t.lib").err().unwrap();
        assert!(d.iter().any(|d| d.code() == LIB0009), "{d:?}");
    }

    #[test]
    fn ff_and_latch_are_read() {
        let src = "library (l) { cell (c) { ff (IQ, IQN) { clocked_on : \"CLK\"; next_state : \"D\"; clear : \"!R\"; clear_preset_var1 : L; } cell_leakage_power : 1; } cell (d) { latch (IQ, IQN) { enable : \"G\"; data_in : \"D\"; } } }";
        let (lib, _) = read(src.as_bytes(), "t.lib").unwrap();
        let s = lib.cells[0].seq.as_ref().unwrap();
        assert_eq!(s.kind, crate::SeqKind::Ff);
        assert_eq!(s.state, ("IQ".to_owned(), "IQN".to_owned()));
        assert_eq!(s.clocked_on.as_ref().unwrap().value, "CLK");
        assert_eq!(s.clear.as_ref().unwrap().value, "!R");
        assert_eq!(s.clear_preset_var1.as_ref().unwrap().value, "L");
        assert!(s.clear_preset_var2.is_none());
        let l = lib.cells[1].seq.as_ref().unwrap();
        assert_eq!(l.kind, crate::SeqKind::Latch);
        assert_eq!(l.clocked_on.as_ref().unwrap().value, "G");
        assert_eq!(l.next_state.as_ref().unwrap().value, "D");
    }

    #[test]
    fn special_cell_attributes_and_the_second_clock_are_read() {
        let src = "library (l) { cell (c) { is_isolation_cell : true; is_clock_isolation_cell : true; is_level_shifter : true; level_shifter_type : HL_LH; always_on : true; retention_cell : \"s\"; switch_cell_type : coarse_grain; pg_pin (VPB) { pg_type : backup_power; } ff (IQ, IQN) { clocked_on : \"CLK\"; clocked_on_also : \"CLK_N\"; next_state : \"D\"; } } cell (d) { } }";
        let (lib, diags) = read(src.as_bytes(), "t.lib").unwrap();
        assert!(
            diags.iter().all(|d| d.code().as_str() == "LIB0011"),
            "{diags:?}"
        );
        let c = &lib.cells[0];
        assert!(c.is_isolation_cell && c.is_clock_isolation_cell && c.is_level_shifter);
        assert_eq!(c.level_shifter_type.as_deref(), Some("HL_LH"));
        assert!(c.always_on);
        assert_eq!(c.retention_cell.as_deref(), Some("s"));
        assert_eq!(c.switch_cell_type.as_deref(), Some("coarse_grain"));
        assert_eq!(c.pg_pins[0].pg_type, "backup_power");
        assert_eq!(
            c.seq
                .as_ref()
                .unwrap()
                .clocked_on_also
                .as_ref()
                .unwrap()
                .value,
            "CLK_N"
        );
        // The other cell has none of them.
        let d = &lib.cells[1];
        assert!(!d.is_isolation_cell && !d.is_clock_isolation_cell && !d.is_level_shifter);
        assert!(!d.always_on && d.retention_cell.is_none() && d.switch_cell_type.is_none());
        // A value that is not a boolean is an error.
        let bad = "library (l) { cell (c) { always_on : maybe; } }";
        assert!(read(bad.as_bytes(), "t.lib").is_err());
    }

    #[test]
    fn hostile_input_gives_errors_with_in_bounds_spans() {
        let deep = format!("library (l) {{ {} }}", "g () {".repeat(100_000));
        let cases: Vec<Vec<u8>> = vec![
            deep.into_bytes(),
            b"library (l) { cell (c) {".to_vec(),
            b"library (l) { time_unit : \"1n".to_vec(),
            b"library (l) { /* ".to_vec(),
            b"library (l) { cell (c) { pin (a) { direction :".to_vec(),
            b"library (l) { cell (c) { pin (a) { timing () { values (".to_vec(),
            b"library (l) { lu_table_template (t) { index_1 (\"1, 2\"".to_vec(),
            b"library (l) { capacitive_load_unit (1".to_vec(),
            b"library (l".to_vec(),
            b"library".to_vec(),
            b"".to_vec(),
            b"cell (c) { }".to_vec(),
            b"library (l) { } extra : 1;".to_vec(),
            b"library (\xff) { }".to_vec(),
            b"library (l) { cell (\xff) { } }".to_vec(),
        ];
        for src in cases {
            let d = read(&src, "t.lib").expect_err(&format!(
                "{:?}",
                String::from_utf8_lossy(&src[..src.len().min(60)])
            ));
            assert_ne!(d.len(), 0);
            for diag in d {
                for loc in &diag.locations {
                    craft_format::span::assert_location_in_bounds(loc, "t.lib", src.len());
                }
            }
        }
    }

    #[test]
    fn constructs_new_to_the_inventory_are_ignored_with_a_note() {
        let src = "library (l) { delay_model : table_lookup; altitude_unit : 1km; soft_error_rate_confidence : 0.5; \
            default_soft_error_rate (t) { } \
            cell (c) { physical_variant_cells : \"a b\"; soft_error_rate (t) { } \
            pin (p) { is_unconnected : true; pull_up_function : \"!A\"; \
            max_input_delta_overdrive_high : 0.3; driver_waveform_rise : w; \
            electromigration () { } \
            timing () { timing_based_variation () { } \
            wave_rise_sampling_index : 2; } } } }";
        let (_, d) = read(src.as_bytes(), "t.lib").unwrap();
        assert!(d.iter().all(|d| d.code() == LIB0005), "{d:?}");
        assert!(d.iter().all(|d| d.severity() == Severity::Note), "{d:?}");
        let msgs: Vec<&str> = d.iter().map(|d| d.message.as_str()).collect();
        for want in [
            "ignored `altitude_unit` in `library` (1 time): soft error rate data lost",
            "ignored `default_soft_error_rate` in `library` (1 time): soft error rate data lost",
            "ignored `soft_error_rate` in `cell` (1 time): soft error rate data lost",
            "ignored `physical_variant_cells` in `cell` (1 time): cell attribute lost",
            "ignored `is_unconnected` in `pin` (1 time): pin attribute lost",
            "ignored `pull_up_function` in `pin` (1 time): pin attribute lost",
            "ignored `driver_waveform_rise` in `pin` (1 time): pin attribute lost",
            "ignored `timing_based_variation` in `timing` (1 time): variation data lost",
            "ignored `wave_rise_sampling_index` in `timing` (1 time): timing attribute lost",
        ] {
            assert!(msgs.contains(&want), "missing {want:?} in {msgs:#?}");
        }
        assert_eq!(d.len(), 12, "{msgs:#?}");
    }

    #[test]
    fn char_when_attributes_in_a_timing_group_are_ignored_not_unknown() {
        let src = "library (l) { delay_model : table_lookup; cell (c) { pin (p) { timing () { char_when : \"A\"; \
            char_when_rise : \"A\"; char_when_fall : \"!A\"; } } } }";
        let (_, d) = read(src.as_bytes(), "t.lib").unwrap();
        assert!(d.iter().all(|d| d.code() == LIB0005), "{d:?}");
        let msgs: Vec<&str> = d.iter().map(|d| d.message.as_str()).collect();
        assert_eq!(
            msgs,
            [
                "ignored `char_when` in `timing` (1 time): characterization setting lost",
                "ignored `char_when_rise` in `timing` (1 time): characterization setting lost",
                "ignored `char_when_fall` in `timing` (1 time): characterization setting lost",
            ]
        );
    }

    #[test]
    fn a_model_group_is_an_error_because_it_holds_cells() {
        let src = "library (l) { model (m) { cell_name : \"c\"; } }";
        let d = read(src.as_bytes(), "t.lib").err().unwrap();
        let e: Vec<_> = d.iter().filter(|d| d.code() == LIB0004).collect();
        assert_eq!(e.len(), 1, "{d:?}");
        assert!(
            e[0].message.starts_with("`model` is not supported: "),
            "{d:?}"
        );
        assert!(e[0].message.contains("cell data"), "{d:?}");
    }

    #[test]
    fn groups_the_reference_names_without_a_description_are_errors() {
        for g in [
            "input_signal_swing",
            "output_signal_swing",
            "pin_capacitance",
        ] {
            let src = format!("library (l) {{ cell (c) {{ pin (p) {{ {g} () {{ }} }} }} }}");
            let d = read(src.as_bytes(), "t.lib").err().unwrap();
            let e: Vec<_> = d.iter().filter(|d| d.code() == LIB0004).collect();
            assert_eq!(e.len(), 1, "{g}: {d:?}");
            assert!(
                e[0].message
                    .starts_with(&format!("`{g}` is not supported: ")),
                "{d:?}"
            );
            assert!(e[0].message.contains("without describing it"), "{d:?}");
        }
    }

    #[test]
    fn a_declared_2017_06_or_2020_09_revision_reads_the_same() {
        // This covers the declaration only. The reader has no version gate and a library does
        // not declare the suite edition; `revision` and `comment` are the only places a file
        // could name one. That old constructs still read is tested by
        // `the_inventory_keeps_every_key_of_the_previous_one` in `tests/it/keywords.rs`.
        let notes = |ed: &str| {
            let src = format!(
                "library (l) {{ revision : \"{ed}\"; comment : \"Liberty {ed}\"; \
                 time_unit : \"1ns\"; delay_model : table_lookup; cell (c) {{ area : 1; }} }}"
            );
            let (lib, d) = read(src.as_bytes(), "t.lib").unwrap();
            assert_eq!(lib.cells.len(), 1);
            d.iter()
                .map(|d| (d.code().clone(), d.severity(), d.message.clone()))
                .collect::<Vec<_>>()
        };
        let old = notes("2017.06");
        assert_eq!(old, notes("2020.09"));
        assert_eq!(
            old.iter().map(|n| n.2.as_str()).collect::<Vec<_>>(),
            [
                "ignored `revision` in `library` (1 time): library setting lost",
                "ignored `comment` in `library` (1 time): library setting lost",
            ]
        );
        assert!(old.iter().all(|n| n.0 == LIB0005 && n.1 == Severity::Note));
    }

    #[test]
    fn a_physical_library_is_rejected_with_its_own_code() {
        for g in ["phys_library", "physical_library"] {
            let src = format!("{g} (p) {{ time_unit : \"1ns\"; }}");
            let d = read(src.as_bytes(), "t.lib").err().unwrap();
            let e: Vec<_> = d.iter().filter(|d| d.code() == LIB0010).collect();
            assert_eq!(e.len(), 1, "{g}: {d:?}");
            assert!(e[0].message.contains(&format!("`{g}`")), "{d:?}");
            assert!(d.iter().all(|d| d.code() != LIB0001), "{g}: {d:?}");
            for diag in &d {
                for loc in &diag.locations {
                    craft_format::span::assert_location_in_bounds(loc, "t.lib", src.len());
                }
            }
        }
        // Any other unknown top level group is still a syntax error.
        let d = read(b"foo (p) { }", "t.lib").err().unwrap();
        assert!(d.iter().any(|d| d.code() == LIB0001), "{d:?}");
        assert!(d.iter().all(|d| d.code() != LIB0010), "{d:?}");
    }

    #[test]
    fn noise_and_power_constructs_of_the_user_guides_are_ignored_with_a_note() {
        let src = "library (l) { delay_model : table_lookup; k_volt_nochange_rise : 0.0; \
            cell (c) { memory () { type : ram; } \
            pin (p) { min_input_noise_width : 0.0; max_input_noise_width : 1.0; \
            hyperbolic_noise_low () { height_coefficient : 0.4; } \
            timing () { steady_state_resistance_high : 1.0; tied_off : true; \
            steady_state_current_low (t) { values (\"1\"); } \
            noise_immunity_high (t) { values (\"1\"); } \
            propagated_noise_peak_time_ratio_low (t) { orders (\"1\"); } } } } }";
        let (_, d) = read(src.as_bytes(), "t.lib").unwrap();
        assert!(d.iter().all(|d| d.code() == LIB0005), "{d:?}");
        assert!(d.iter().all(|d| d.severity() == Severity::Note), "{d:?}");
        let msgs: Vec<&str> = d.iter().map(|d| d.message.as_str()).collect();
        for want in [
            "ignored `k_volt_nochange_rise` in `library` (1 time): operating point data lost",
            "ignored `memory` in `cell` (1 time): memory description lost",
            "ignored `min_input_noise_width` in `pin` (1 time): noise model lost",
            "ignored `max_input_noise_width` in `pin` (1 time): noise model lost",
            "ignored `hyperbolic_noise_low` in `pin` (1 time): noise model lost",
            "ignored `steady_state_resistance_high` in `timing` (1 time): noise model lost",
            "ignored `tied_off` in `timing` (1 time): noise model lost",
            "ignored `steady_state_current_low` in `timing` (1 time): noise model lost",
            "ignored `noise_immunity_high` in `timing` (1 time): noise model lost",
            "ignored `propagated_noise_peak_time_ratio_low` in `timing` (1 time): noise model lost",
        ] {
            assert!(msgs.contains(&want), "missing {want:?} in {msgs:#?}");
        }
        assert_eq!(d.len(), 10, "{msgs:#?}");
    }

    #[test]
    fn constructs_that_would_lose_cell_data_or_timing_are_errors() {
        for (src, name, why) in [
            (
                "library (l) { scaled_cell (c) { } }",
                "scaled_cell",
                "derated cell timing",
            ),
            (
                "library (l) { cell (c) { pin (p) { bus_type : b; } } }",
                "bus_type",
                "attribute of a bus group",
            ),
            (
                "library (l) { cell (c) { pin (p) { timing () { intrinsic_rise : 1.0; } } } }",
                "intrinsic_rise",
                "linear and piecewise",
            ),
            (
                "library (l) { cell (c) { pin (p) { timing () { related_bus_pins : \"A\"; } } } }",
                "related_bus_pins",
                "bus timing arcs",
            ),
            (
                "library (l) { cell (c) { pin (p) { timing () { cell_rise (t) { orders (\"1\"); } } } } }",
                "orders",
                "polynomial tables",
            ),
            (
                "library (l) { cell (c) { pin (p) { timing () { cell_rise (t) { variable_1_range (0, 1); } } } } }",
                "variable_1_range",
                "polynomial tables",
            ),
        ] {
            let d = read(src.as_bytes(), "t.lib").err().unwrap();
            let e: Vec<_> = d.iter().filter(|d| d.code() == LIB0004).collect();
            assert_eq!(e.len(), 1, "{name}: {d:?}");
            assert!(
                e[0].message
                    .starts_with(&format!("`{name}` is not supported: ")),
                "{d:?}"
            );
            assert!(e[0].message.contains(why), "{name}: {d:?}");
        }
    }

    #[test]
    fn pad_attributes_units_and_levels_are_read() {
        let src = crate::fuzz::SEEDS_LIBERTY
            .iter()
            .find(|s| s.contains("library (pads)"))
            .unwrap();
        let (lib, d) = read(src.as_bytes(), "p.lib").unwrap();
        assert!(d.iter().all(|d| d.code() != LIB0006), "{d:?}");
        assert_eq!(lib.voltage_unit.as_ref().unwrap().value, "1V");
        assert_eq!(lib.current_unit.as_ref().unwrap().value, "1mA");
        let maps: Vec<(&str, f64)> = lib
            .voltage_maps
            .iter()
            .map(|m| (m.name.as_str(), m.value.value))
            .collect();
        assert_eq!(maps, [("VDDIO", 3.3), ("VSSIO", 0.0)]);
        let i = &lib.input_voltages[0];
        assert_eq!(i.name, "PADIN");
        assert_eq!(
            (
                i.vil.as_ref().unwrap().value,
                i.vih.as_ref().unwrap().value,
                i.vimin.as_ref().unwrap().value,
                i.vimax.as_ref().unwrap().value
            ),
            (0.8, 2.4, 0.0, 3.6)
        );
        assert_eq!(lib.output_voltages[0].voh.as_ref().unwrap().value, 3.0);
        let c = &lib.cells[0];
        assert!(c.pad_cell && c.dont_touch && !c.is_filler_cell);
        assert_eq!(c.pad_slots.len(), 1);
        assert_eq!(
            (c.pad_slots[0].name.as_str(), c.pad_slots[0].value.value),
            ("bond_pads", 1.0)
        );
        assert_eq!(lib.cell_areas.len(), 2);
        // `pad_drivers` is a resource other than pad slots: noted, not read.
        assert!(
            d.iter()
                .any(|d| d.code() == LIB0005 && d.message.contains("pad_drivers")),
            "{d:?}"
        );
        assert_eq!(c.pg_pins[0].voltage_name.as_deref(), Some("VDDIO"));
        assert!(!c.pg_pins[0].is_pad);
        let pad = &c.pins[0];
        assert!(pad.is_pad);
        assert_eq!(pad.drive_current.as_ref().unwrap().value, 4.0);
        assert_eq!(pad.related_power_pin.as_deref(), Some("VDDIO"));
        assert_eq!(pad.related_ground_pin.as_deref(), Some("VSSIO"));
        assert_eq!(pad.output_voltage.as_deref(), Some("PADOUT"));
        assert_eq!(c.pins[1].input_voltage.as_deref(), Some("PADIN"));
        assert!(lib.cells[1].is_filler_cell);
    }

    #[test]
    fn define_cell_area_is_checked() {
        let bad = |body: &str, want: &str| {
            let src = format!("library (t) {{ {body} }}");
            let e = read(src.as_bytes(), "t.lib").unwrap_err();
            assert!(
                e.iter()
                    .any(|d| d.code() == LIB0007 && d.message.contains(want)),
                "{body}: {e:?}"
            );
        };
        bad(
            "cell (c) { } define_cell_area (b, pad_slots);",
            "after a cell",
        );
        bad("define_cell_area (area, pad_slots);", "attribute of a cell");
        bad(
            "define_cell_area (b, pad_slots); define_cell_area (b, pad_driver_sites);",
            "`pad_slots` and as `pad_driver_sites`",
        );
        bad(
            "define_cell_area (b, pad_slots); cell (c) { b : 1; b : 2; }",
            "given twice",
        );
        // The same definition twice is no conflict.
        let src = "library (t) { define_cell_area (b, pad_slots); define_cell_area (b, pad_slots); cell (c) { b : 2; } }";
        let (lib, _) = read(src.as_bytes(), "t.lib").unwrap();
        assert_eq!(lib.cell_areas.len(), 1);
        assert_eq!(lib.cells[0].pad_slots.len(), 1);
    }

    #[test]
    fn a_pad_attribute_that_is_not_a_boolean_or_number_is_lib0007() {
        for body in [
            "cell (c) { pad_cell : maybe; }",
            "define_cell_area (b, pad_slots); cell (c) { b : many; }",
            "define_cell_area (b, nonsense);",
            "cell (c) { pin (p) { is_pad : 3; } }",
            "cell (c) { pin (p) { drive_current : fast; } }",
            "voltage_map (a);",
            "input_voltage (x) { vil : high; }",
        ] {
            let src = format!("library (t) {{ {body} }}");
            let e = read(src.as_bytes(), "t.lib").unwrap_err();
            assert!(e.iter().any(|d| d.code() == LIB0007), "{body}: {e:?}");
        }
    }

    #[test]
    fn sky130_reads_clean() {
        let path = craft_testdata::sky130_hd().join("sky130_fd_sc_hd__tt_025C_1v80.lib");
        let src = std::fs::read(path).unwrap();
        let (lib, diags) = read(&src, "sky130.lib").unwrap();
        assert_eq!(lib.cells.len(), 428);
        assert!(
            diags.iter().all(|d| d.code() != LIB0006),
            "{:?}",
            diags
                .iter()
                .filter(|d| d.code() == LIB0006)
                .collect::<Vec<_>>()
        );
        assert_eq!(lib.cells.iter().filter(|c| c.has_statetable).count(), 6);
        let inv = lib
            .cells
            .iter()
            .find(|c| c.name == "sky130_fd_sc_hd__inv_1")
            .unwrap();
        let a = inv.pins.iter().find(|p| p.name == "A").unwrap();
        assert_eq!(&*a.capacitance.as_ref().unwrap().text, "0.0023020000");
    }

    /// The `Small` group of the sky130 hd library, as published.
    const SKY130_WIRE_LOAD: &str = r#"library (w) {
  delay_model : table_lookup;
  wire_load("Small") {
    capacitance : 1.42e-05;
    resistance : 0.0745;
    slope : 8.3631;
    fanout_length( 1, 23.2746);
    fanout_length( 2, 32.1136);
    fanout_length( 3, 48.4862);
    fanout_length( 4, 64.0974);
    fanout_length( 5, 86.2649);
    fanout_length( 6, 84.2649);
  }
  default_wire_load : "Small" ;
  default_wire_load_mode : top;
}"#;

    fn wire_load_read(src: &str) -> Result<(Library, Vec<Diagnostic>), Vec<Diagnostic>> {
        read(src.as_bytes(), "w.lib")
    }

    #[test]
    fn reads_the_sky130_wire_load_exactly() {
        let (lib, diags) = wire_load_read(SKY130_WIRE_LOAD).unwrap();
        assert!(
            diags.iter().all(|d| d.code() == LIB0011),
            "no diagnostic for a wire load: {diags:?}"
        );
        let [w] = &lib.wire_loads[..] else {
            panic!("one group")
        };
        assert_eq!(w.name, "Small");
        let t = |n: &Option<Num>| n.as_ref().map(|n| (n.value, n.text.to_string()));
        assert_eq!(t(&w.capacitance), Some((1.42e-5, "1.42e-05".to_owned())));
        assert_eq!(t(&w.resistance), Some((0.0745, "0.0745".to_owned())));
        assert_eq!(t(&w.slope), Some((8.3631, "8.3631".to_owned())));
        assert_eq!(t(&w.area), None);
        let got: Vec<(u32, f64)> = w.fanout_length.iter().map(|(f, l)| (*f, l.value)).collect();
        // The table is not monotone in the length: 86.2649 at 5, then 84.2649 at 6.
        assert_eq!(
            got,
            [
                (1, 23.2746),
                (2, 32.1136),
                (3, 48.4862),
                (4, 64.0974),
                (5, 86.2649),
                (6, 84.2649)
            ]
        );
        assert_eq!(lib.default_wire_load.as_ref().unwrap().value, "Small");
        assert_eq!(lib.default_wire_load_mode.as_ref().unwrap().value, "top");
    }

    #[test]
    fn the_sky130_file_has_four_wire_loads_and_no_diagnostic_for_them() {
        let path = craft_testdata::sky130_hd().join("sky130_fd_sc_hd__tt_025C_1v80.lib");
        let src = std::fs::read(path).unwrap();
        let (lib, diags) = read(&src, "sky130.lib").unwrap();
        let names: Vec<&str> = lib.wire_loads.iter().map(|w| w.name.as_str()).collect();
        assert_eq!(names, ["Small", "Medium", "Large", "Huge"]);
        assert_eq!(lib.wire_loads[3].fanout_length[5].1.value, 84.2649);
        assert!(
            diags
                .iter()
                .all(|d| !d.message.contains("wire_load") || d.code() != LIB0005),
            "{diags:?}"
        );
    }

    #[test]
    fn fanouts_out_of_order_are_lib0013() {
        for (second, first) in [("2", "3"), ("3", "3")] {
            let src = format!(
                "library (w) {{ delay_model : table_lookup;\n wire_load (m) {{\n \
                 fanout_length ({first}, 1.0);\n fanout_length ({second}, 2.0);\n }} }}"
            );
            let e = wire_load_read(&src).unwrap_err();
            let [d] = &e[..] else { panic!("{e:?}") };
            assert_eq!(d.code(), &LIB0013, "{second} after {first}");
            assert_eq!(
                d.message,
                format!(
                    "`fanout_length`: fanout {second} of wire load `m` follows {first}; the \
                     fanouts must increase"
                ),
            );
        }
    }

    #[test]
    fn a_bad_wire_load_value_is_lib0007() {
        for (stmt, why) in [
            (
                "fanout_length (1.5, 1.0);",
                "fanout `1.5` is not a whole number",
            ),
            (
                "fanout_length (-1, 1.0);",
                "fanout `-1` is not a whole number",
            ),
            ("fanout_length (1);", "expected `(fanout, length)`"),
            ("fanout_length (1, x);", "`x` is not a number"),
            ("capacitance : high;", "`high` is not a number"),
        ] {
            let src = format!("library (w) {{ wire_load (m) {{ {stmt} }} }}");
            let e = wire_load_read(&src).unwrap_err();
            assert_eq!(e[0].code(), LIB0007, "{stmt}");
            assert!(e[0].message.contains(why), "{stmt}: {:?}", e[0]);
        }
    }

    #[test]
    fn default_wire_load_mode_takes_the_three_published_values() {
        for mode in ["top", "segmented", "enclosed"] {
            let src = format!(
                "library (w) {{ delay_model : table_lookup; default_wire_load_mode : {mode}; \
                 pulling_resistance_unit : \"1ohm\"; }}"
            );
            let (lib, _) = wire_load_read(&src).unwrap();
            assert_eq!(lib.default_wire_load_mode.unwrap().value, mode);
            assert_eq!(lib.pulling_resistance_unit.unwrap().value, "1ohm");
        }
        let src = "library (w) { default_wire_load_mode : flat; }";
        let e = wire_load_read(src).unwrap_err();
        let errors: Vec<_> = e.iter().filter(|d| d.code() == LIB0014).collect();
        let [d] = &errors[..] else { panic!("{e:?}") };
        assert_eq!(
            d.message,
            "`default_wire_load_mode`: `flat` is not `top`, `segmented` or `enclosed`"
        );
    }

    #[test]
    fn reads_a_wire_load_selection() {
        let src = "library (w) { delay_model : table_lookup;\n \
            wire_load_selection (sel) {\n wire_load_from_area (0, 100, small);\n \
            wire_load_from_area (100, 1e3, \"big\");\n } }";
        let (lib, _) = wire_load_read(src).unwrap();
        let [s] = &lib.wire_load_selections[..] else {
            panic!("one group")
        };
        assert_eq!(s.name, "sel");
        let r: Vec<(f64, f64, &str)> = s
            .ranges
            .iter()
            .map(|r| (r.min.value, r.max.value, r.model.as_str()))
            .collect();
        assert_eq!(r, [(0.0, 100.0, "small"), (100.0, 1000.0, "big")]);
        let bad = "library (w) { wire_load_selection (sel) { wire_load_from_area (5, 1, m); } }";
        let e = wire_load_read(bad).unwrap_err();
        assert_eq!(e[0].code(), LIB0007);
        assert!(e[0].message.contains("the area range `5` to `1` is empty"));
    }

    #[test]
    fn wire_load_table_interconnect_delay_and_wire_factors_are_noted_once_each() {
        let src = "library (w) { delay_model : table_lookup;\n \
            wire_load_table (t) { fanout_length (1, 0.2); }\n \
            k_process_wire_cap : 1.0;\n k_volt_wire_cap : 1.0;\n \
            wire_load (m) { interconnect_delay (d) { values (\"1\"); } } }";
        let (_, diags) = wire_load_read(src).unwrap();
        let notes: Vec<String> = diags
            .iter()
            .filter(|d| d.code() == LIB0005)
            .map(|d| d.message.clone())
            .collect();
        for (name, lost) in [
            ("wire_load_table", "wire load table data lost"),
            (
                "k_process_wire_cap",
                "wire capacitance and resistance scale factors lost",
            ),
            (
                "k_volt_wire_cap",
                "wire capacitance and resistance scale factors lost",
            ),
            ("interconnect_delay", "interconnect delay data lost"),
        ] {
            let m: Vec<_> = notes.iter().filter(|n| n.contains(name)).collect();
            assert_eq!(m.len(), 1, "{name}: {notes:?}");
            assert!(m[0].contains(lost), "{name}: {m:?}");
        }
    }
}
