//! The cell definitions of Clause 7 (Task 6a).

use craft_api::diag::Severity;
use sc_upf::CommandKind;
use sc_upf::model::{
    CellDef, ClampType, IsolationLocation, Level, NoEnable, ShiftDirection, ShifterLocation,
    SwitchType, Trigger,
};

use crate::{View, run_in};

fn parsed(text: &str) -> sc_upf::expr::Expr {
    sc_upf::expr::parse_in(text, &sc_upf::Scope::root("top")).unwrap()
}

fn read(text: &str) -> crate::Run {
    run_in(text, &[], View::flat())
}

fn fails(text: &str, code: &str) -> String {
    let run = read(text);
    let d = run.errs();
    let first = d.iter().find(|d| d.severity() == Severity::Error).unwrap();
    assert_eq!(first.code().as_str(), code, "{d:#?}");
    first.message.clone()
}

fn defs(text: &str) -> Vec<CellDef> {
    read(text)
        .ok()
        .0
        .commands
        .iter()
        .filter_map(|c| match &c.kind {
            CommandKind::DefineCell(d) => Some(d.clone()),
            _ => None,
        })
        .collect()
}

#[test]
fn an_always_on_cell_is_recorded_with_its_enables_as_text() {
    let d = defs(
        "define_always_on_cell -cells {aon1 aon2} -power VDD_BACKUP -ground VSS -power_switchable VDD -isolated_pins {{pin1 pin2} {pin3}} -enable {!iso1 \"\"}\n",
    );
    let CellDef::AlwaysOn(c) = &d[0] else {
        panic!()
    };
    assert_eq!(c.cells, ["aon1", "aon2"]);
    assert_eq!((c.power.as_str(), c.ground.as_str()), ("VDD_BACKUP", "VSS"));
    assert_eq!(c.power_switchable.as_deref(), Some("VDD"));
    assert_eq!(c.isolated_pins.as_ref().unwrap().len(), 2);
    let e = c.enable.as_ref().unwrap();
    assert_eq!(e[0].as_ref().unwrap(), &parsed("!iso1"));
    assert!(e[1].is_none());
    assert_eq!(d[0].command(), "define_always_on_cell");
    let m = fails(
        "define_always_on_cell -cells a -power P -ground G\n",
        "UPF0114",
    );
    assert!(
        m.contains("-power_switchable") && m.contains("-ground_switchable"),
        "{m}"
    );
    let m = fails(
        "define_always_on_cell -cells a -power P -ground G -ground_switchable S -isolated_pins {{a} {b}} -enable {x}\n",
        "UPF0101",
    );
    assert!(
        m.contains("1 expressions") && m.contains("2 pin lists"),
        "{m}"
    );
    let m = fails(
        "define_always_on_cell -cells a -power P -ground G -ground_switchable S -enable {x}\n",
        "UPF0114",
    );
    assert!(m.contains("`-isolated_pins`"), "{m}");
    let m = fails(
        "define_always_on_cell -power P -ground G -power_switchable S\n",
        "UPF0114",
    );
    assert!(m.contains("`-cells`"), "{m}");
}

#[test]
fn a_diode_clamp_needs_the_pins_of_its_type() {
    let d = defs("define_diode_clamp -cells cellA -data_pins in1 -type power -power VDD1\n");
    let CellDef::DiodeClamp(c) = &d[0] else {
        panic!()
    };
    assert_eq!(c.clamp_type(), ClampType::Power);
    assert_eq!(c.data_pins, ["in1"]);
    // The default type is power.
    let d = defs("define_diode_clamp -cells a -data_pins in1 -power VDD1\n");
    let CellDef::DiodeClamp(c) = &d[0] else {
        panic!()
    };
    assert_eq!(c.clamp_type, None);
    assert_eq!(c.clamp_type(), ClampType::Power);
    let m = fails("define_diode_clamp -cells a -data_pins in1\n", "UPF0114");
    assert!(m.contains("`-power` or `-ground`"), "{m}");
    let m = fails(
        "define_diode_clamp -cells a -data_pins in1 -type both -power VDD\n",
        "UPF0114",
    );
    assert!(m.contains("`-ground`"), "{m}");
    let m = fails(
        "define_diode_clamp -cells a -data_pins in1 -type ground -power VDD\n",
        "UPF0114",
    );
    assert!(m.contains("`-ground`"), "{m}");
    fails(
        "define_diode_clamp -cells a -data_pins in1 -type up -power P\n",
        "UPF0033",
    );
}

#[test]
#[allow(clippy::many_single_char_names, reason = "short names of one table")]
fn an_isolation_cell_has_one_enable_style() {
    let d = defs(
        "define_isolation_cell -cells iso_cell1 -power VDD -ground GVSS -enable iso_en -valid_location any -always_on_pins {a b} -aux_enables {e1 e2} -non_dedicated\ndefine_isolation_cell -cells mbit -pin_groups {{d1 o1 i1} {d2 o2}} -power VDD -ground VSS\ndefine_isolation_cell -cells nen -no_enable hold -power VDD -ground VSS\ndefine_isolation_cell -cells clamp -enable en -clamp_cell high -power VDD\n",
    );
    let CellDef::Isolation(a) = &d[0] else {
        panic!()
    };
    assert_eq!(a.valid_location(), IsolationLocation::Any);
    assert_eq!(a.enable.as_deref(), Some("iso_en"));
    assert_eq!(a.aux_enables.as_ref().unwrap(), &["e1", "e2"]);
    assert!(a.non_dedicated);
    let CellDef::Isolation(b) = &d[1] else {
        panic!()
    };
    let g = b.pin_groups.as_ref().unwrap();
    assert_eq!(g[0].enable.as_deref(), Some("i1"));
    assert_eq!(g[1].enable, None);
    assert_eq!(b.valid_location(), IsolationLocation::Sink);
    let CellDef::Isolation(c) = &d[2] else {
        panic!()
    };
    assert_eq!(c.no_enable, Some(NoEnable::Hold));
    let CellDef::Isolation(c) = &d[3] else {
        panic!()
    };
    assert_eq!(c.clamp_cell, Some(Level::High));
    let m = fails("define_isolation_cell -cells c\n", "UPF0114");
    assert!(m.contains("-no_enable"), "{m}");
    let m = fails(
        "define_isolation_cell -cells c -enable e -no_enable low\n",
        "UPF0115",
    );
    assert!(m.contains("-enable, -no_enable"), "{m}");
    let m = fails(
        "define_isolation_cell -cells c -enable e -clamp_cell high -ground G\n",
        "UPF0115",
    );
    assert!(m.contains("`-power` only"), "{m}");
    let m = fails(
        "define_isolation_cell -cells c -enable e -clamp_cell low -power P\n",
        "UPF0115",
    );
    assert!(m.contains("`-ground` only"), "{m}");
    fails(
        "define_isolation_cell -cells c -no_enable low -clamp_cell low\n",
        "UPF0114",
    );
    let m = fails(
        "define_isolation_cell -cells c -pin_groups {{a b} {a c}} -power P -ground G\n",
        "UPF0106",
    );
    assert!(m.contains("`a`"), "{m}");
}

#[test]
fn a_level_shifter_cell_has_ranges_that_go_in_pairs() {
    let d = defs(
        "define_level_shifter_cell -cells LSLH -input_voltage_range {{0.8 0.9} {0.9 1.0}} -output_voltage_range {{1.0 1.1} {1.1 1.2}} -input_power_pin VL -output_power_pin VH -ground VSS -direction high_to_low -valid_location either -bypass_enable {byp} -multi_stage 2 -enable en\ndefine_level_shifter_cell -cells mb -ground_input_voltage_range {{0.2 0.2}} -ground_output_voltage_range {{0.0 0.0}} -pin_groups {{d1 o1}}\n",
    );
    let CellDef::LevelShifter(c) = &d[0] else {
        panic!()
    };
    assert_eq!(c.input_voltage_range.as_ref().unwrap().len(), 2);
    assert_eq!(c.input_voltage_range.as_ref().unwrap()[1].1.get(), 1.0);
    assert_eq!(c.direction(), ShiftDirection::HighToLow);
    assert_eq!(c.valid_location(), ShifterLocation::Either);
    assert_eq!(c.bypass_enable.as_ref().unwrap(), &parsed("byp"));
    assert_eq!(c.multi_stage, Some(2));
    let CellDef::LevelShifter(c) = &d[1] else {
        panic!()
    };
    assert_eq!(c.direction, None);
    assert_eq!(c.direction(), ShiftDirection::LowToHigh);
    assert_eq!(c.valid_location(), ShifterLocation::Sink);
    let m = fails(
        "define_level_shifter_cell -cells a -direction both\n",
        "UPF0114",
    );
    assert!(m.contains("-input_voltage_range"), "{m}");
    let m = fails(
        "define_level_shifter_cell -cells a -input_voltage_range {{1 1} {2 2}} -output_voltage_range {{1 1}}\n",
        "UPF0101",
    );
    assert!(m.contains("2 ranges") && m.contains('1'), "{m}");
    let m = fails(
        "define_level_shifter_cell -cells a -input_voltage_range {{1 1}}\n",
        "UPF0114",
    );
    assert!(m.contains("`-output_voltage_range`"), "{m}");
    let m = fails(
        "define_level_shifter_cell -cells a -input_voltage_range {{2 1}} -output_voltage_range {{1 1}}\n",
        "UPF0033",
    );
    assert!(m.contains("lower bound above"), "{m}");
    let m = fails(
        "define_level_shifter_cell -cells a -input_voltage_range {{1 1}} -output_voltage_range {{1 1}} -ground G -input_ground_pin GI\n",
        "UPF0115",
    );
    assert!(
        m.contains("-ground") && m.contains("-input_ground_pin"),
        "{m}"
    );
    fails(
        "define_level_shifter_cell -cells a -input_voltage_range {{1 1}} -output_voltage_range {{1 1}} -enable e -pin_groups {{a b}}\n",
        "UPF0115",
    );
    fails(
        "define_level_shifter_cell -cells a -input_voltage_range {{1 1}} -output_voltage_range {{1 1}} -multi_stage 0\n",
        "UPF0033",
    );
    // A cell has several definitions (stages, power and ground part): not a conflict. The
    // same definition again is none either.
    defs(
        "define_level_shifter_cell -cells a -input_voltage_range {{1 1}} -output_voltage_range {{1 1}}\ndefine_level_shifter_cell -cells a -input_voltage_range {{1 1}} -output_voltage_range {{1 1}}\ndefine_level_shifter_cell -cells a -ground_input_voltage_range {{0 0}} -ground_output_voltage_range {{0.1 0.1}}\n",
    );
    defs(
        "define_level_shifter_cell -cells a -input_voltage_range {{1 1}} -output_voltage_range {{1 1}} -multi_stage 1\ndefine_level_shifter_cell -cells a -input_voltage_range {{2 2}} -output_voltage_range {{3 3}} -multi_stage 2\n",
    );
}

#[test]
fn a_power_switch_cell_has_the_pins_of_its_type() {
    let d = defs(
        "define_power_switch_cell -cells 2stage -stage_1_enable !I1 -stage_1_output O1 -stage_2_enable I2 -stage_2_output !O2 -type header -power_switchable VOUT -power VIN -always_on_pins {a b} -gate_bias_pin VB\n",
    );
    let CellDef::PowerSwitch(c) = &d[0] else {
        panic!()
    };
    assert_eq!(c.switch_type, SwitchType::Header);
    assert_eq!(c.stage_1_enable, parsed("!I1"));
    assert_eq!(c.stage_2_output.as_ref().unwrap(), &parsed("!O2"));
    assert_eq!(c.always_on_pins.as_ref().unwrap(), &["a", "b"]);
    let m = fails(
        "define_power_switch_cell -cells s -type header -stage_1_enable en -ground_switchable G -ground V\n",
        "UPF0114",
    );
    assert!(m.contains("-power_switchable"), "{m}");
    let m = fails(
        "define_power_switch_cell -cells s -type footer -stage_1_enable en -ground_switchable G -ground V -power P\n",
        "UPF0115",
    );
    assert!(m.contains("`-power`"), "{m}");
    let m = fails(
        "define_power_switch_cell -cells s -type footer -stage_1_enable en -ground_switchable G -ground V -stage_2_output o\n",
        "UPF0114",
    );
    assert!(m.contains("-stage_2_enable"), "{m}");
    fails(
        "define_power_switch_cell -cells s -type header -power_switchable A -power B\n",
        "UPF0114",
    );
    fails(
        "define_power_switch_cell -cells s -type middle -stage_1_enable e\n",
        "UPF0033",
    );
}

#[test]
fn a_retention_cell_records_its_functions_and_checks() {
    let d = defs(
        "define_retention_cell -cells R -power VDD -ground VSS -cell_type FF_CKLO -restore_function {RESTORE low} -save_function {SAVE posedge} -restore_check {clk} -save_check {!clk} -retention_check {x} -hold_check {clk} -always_on_components {u/l} -always_on_pins {q}\n",
    );
    let CellDef::Retention(c) = &d[0] else {
        panic!()
    };
    assert_eq!(c.cell_type.as_deref(), Some("FF_CKLO"));
    assert_eq!(
        c.restore_function,
        Some(("RESTORE".to_owned(), Trigger::Low))
    );
    assert_eq!(c.save_function, Some(("SAVE".to_owned(), Trigger::Posedge)));
    assert_eq!(c.restore_check.as_ref().unwrap(), &parsed("clk"));
    assert_eq!(c.hold_check.as_ref().unwrap(), &["clk"]);
    let m = fails(
        "define_retention_cell -cells R -power P -ground G -restore_function {pg high} -save_function {pg high}\n",
        "UPF0106",
    );
    assert!(m.contains("`pg`"), "{m}");
    // The same pin with another level is fine.
    defs(
        "define_retention_cell -cells R -power P -ground G -restore_function {pg high} -save_function {pg low}\n",
    );
    fails(
        "define_retention_cell -cells R -power P -ground G -save_function {pg}\n",
        "UPF0033",
    );
    fails(
        "define_retention_cell -cells R -power P -ground G -save_check {}\n",
        "UPF0033",
    );
    let m = fails("define_retention_cell -cells R -power P\n", "UPF0114");
    assert!(m.contains("`-ground`"), "{m}");
}

#[test]
fn a_cell_defined_twice_by_one_command_must_agree() {
    // The same definition twice is fine, and a cell in a list is defined for each.
    let d = defs(
        "define_retention_cell -cells {A B} -power P -ground G\ndefine_retention_cell -cells A -power P -ground G\n",
    );
    assert_eq!(d.len(), 2);
    let m = fails(
        "define_retention_cell -cells {A B} -power P -ground G\ndefine_retention_cell -cells B -power P2 -ground G\n",
        "UPF0106",
    );
    assert!(
        m.contains("`B`") && m.contains("define_retention_cell"),
        "{m}"
    );
    // Another command may define the same cell.
    defs(
        "define_isolation_cell -cells A -enable e -power P -ground G\ndefine_retention_cell -cells A -power P -ground G\n",
    );
}

#[test]
fn a_function_may_be_written_with_the_inner_list() {
    let d =
        defs("define_retention_cell -cells R -power P -ground G -restore_function {{pg high}}\n");
    let CellDef::Retention(c) = &d[0] else {
        panic!()
    };
    assert_eq!(c.restore_function, Some(("pg".to_owned(), Trigger::High)));
    let m = fails(
        "define_isolation_cell -cells c -enable e -clamp_cell high -power_switchable S\n",
        "UPF0115",
    );
    assert!(m.contains("`-power_switchable`"), "{m}");
}

#[test]
fn an_isolation_cell_that_is_no_clamp_cell_needs_power_and_ground() {
    let m = fails(
        "define_isolation_cell -cells c -enable e -power P\n",
        "UPF0116",
    );
    assert!(m.contains("`-ground` is missing"), "{m}");
    let m = fails(
        "define_isolation_cell -cells c -no_enable hold -ground G\n",
        "UPF0116",
    );
    assert!(m.contains("`-power` is missing"), "{m}");
    // A clamp cell has one supply pin (7.4).
    defs("define_isolation_cell -cells c -enable e -clamp_cell low -ground G\n");
}

#[test]
fn definitions_of_a_level_shifter_cell_are_compared_by_stage_and_part() {
    let one = "define_level_shifter_cell -cells a -input_voltage_range {{1 1}} -output_voltage_range {{2 2}}";
    // The same stage and part with other options conflicts (7.5).
    let m = fails(
        &format!(
            "{one}\ndefine_level_shifter_cell -cells a -input_voltage_range {{{{1 1}}}} -output_voltage_range {{{{3 3}}}}\n"
        ),
        "UPF0117",
    );
    assert!(m.contains("`a`") && m.contains("power"), "{m}");
    let m = fails(
        &format!("{one} -multi_stage 2\n{one} -multi_stage 2 -direction both\n"),
        "UPF0117",
    );
    assert!(m.contains("stage 2"), "{m}");
    // Another stage, or the ground part, is another definition.
    defs(&format!(
        "{one} -multi_stage 1\n{one} -multi_stage 2 -direction both\n"
    ));
    // A later cell list that names the cell again conflicts as well.
    fails(
        &format!(
            "{one}\ndefine_level_shifter_cell -cells {{b a}} -input_voltage_range {{{{1 1}}}} -output_voltage_range {{{{9 9}}}}\n"
        ),
        "UPF0117",
    );
}

#[test]
fn a_malformed_expression_of_a_cell_definition_is_refused() {
    let cases = [
        (
            "define_always_on_cell -cells a -power P -ground G -power_switchable S -isolated_pins {{a}} -enable {{x &&}}\n",
            "-enable",
        ),
        (
            "define_level_shifter_cell -cells a -input_voltage_range {{1 1}} -output_voltage_range {{1 1}} -bypass_enable {x && }\n",
            "-bypass_enable",
        ),
        (
            "define_power_switch_cell -cells s -type header -power_switchable O -power I -stage_1_enable {x && }\n",
            "-stage_1_enable",
        ),
        (
            "define_power_switch_cell -cells s -type header -power_switchable O -power I -stage_1_enable en -stage_1_output {x && }\n",
            "-stage_1_output",
        ),
        (
            "define_power_switch_cell -cells s -type header -power_switchable O -power I -stage_1_enable en -stage_2_enable {x && }\n",
            "-stage_2_enable",
        ),
        (
            "define_power_switch_cell -cells s -type header -power_switchable O -power I -stage_1_enable en -stage_2_enable e2 -stage_2_output {x && }\n",
            "-stage_2_output",
        ),
        (
            "define_retention_cell -cells R -power VDD -ground VSS -cell_type FF_CKLO -restore_function {RESTORE low} -save_function {SAVE posedge} -restore_check {x && }\n",
            "-restore_check",
        ),
        (
            "define_retention_cell -cells R -power VDD -ground VSS -cell_type FF_CKLO -restore_function {RESTORE low} -save_function {SAVE posedge} -save_check {x && }\n",
            "-save_check",
        ),
        (
            "define_retention_cell -cells R -power VDD -ground VSS -cell_type FF_CKLO -restore_function {RESTORE low} -save_function {SAVE posedge} -retention_check {x && }\n",
            "-retention_check",
        ),
    ];
    for (text, opt) in cases {
        let m = fails(text, "UPF0056");
        assert!(m.contains(opt) && m.contains("column"), "{opt}: {m}");
    }
}
