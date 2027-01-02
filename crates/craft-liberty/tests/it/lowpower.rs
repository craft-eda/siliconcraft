//! The low-power and supply constructs of Liberty are read, not dropped: pin roles of isolation
//! cells and level shifters, voltage ranges, supply functions, retention data, operating
//! conditions and supply groups (Reference Manual R-2020.09 and User Guide Volume 1).
#![allow(clippy::unwrap_used, reason = "test code")]

use std::path::{Path, PathBuf};

use craft_api::diag::Diagnostic;
use craft_format::Spanned;
use craft_format::coverage::Support;
use craft_liberty::{self as liberty, Library, expr};
use craft_text::num::Num;

fn read_file(path: &Path) -> Library {
    let src = std::fs::read(path).unwrap();
    liberty::read(&src, &path.display().to_string())
        .unwrap_or_else(|d| panic!("{}: {d:?}", path.display()))
        .0
}

fn sky130() -> Library {
    read_file(&craft_testdata::sky130_hd().join("sky130_fd_sc_hd__tt_025C_1v80.lib"))
}

/// The `.lib` files of a folder, in name order.
fn libs(dir: &Path) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "lib"))
        .collect();
    v.sort();
    v
}

/// The `.lib` files of the RVT class of a kit that has several Vt classes, in name order: the
/// counts of the tests below are those of these five files.
fn rvt_libs(dir: &Path) -> Vec<PathBuf> {
    let v: Vec<PathBuf> = libs(dir)
        .into_iter()
        .filter(|p| {
            p.file_name()
                .is_some_and(|n| n.to_string_lossy().contains("_RVT_"))
        })
        .collect();
    assert_eq!(v.len(), 5, "{}", dir.display());
    v
}

fn read(src: &str) -> (Library, Vec<Diagnostic>) {
    liberty::read(src.as_bytes(), "t.lib").unwrap()
}

fn read_err(src: &str) -> Vec<Diagnostic> {
    liberty::read(src.as_bytes(), "t.lib").unwrap_err()
}

/// A library with the given text inside one cell.
fn in_cell(body: &str) -> String {
    format!("library (l) {{ delay_model : table_lookup; cell (c) {{ {body} }} }}")
}

fn f(n: &Num) -> f64 {
    n.value
}

#[test]
fn sky130_isolation_cells_read_their_pin_roles() {
    let lib = sky130();
    let cells: Vec<_> = lib.cells.iter().filter(|c| c.is_isolation_cell).collect();
    assert_eq!(cells.len(), 11);
    for c in cells {
        let enable = c
            .pins
            .iter()
            .filter(|p| p.isolation_cell_enable_pin == Some(true))
            .count();
        let data = c
            .pins
            .iter()
            .filter(|p| p.isolation_cell_data_pin == Some(true))
            .count();
        assert_eq!((enable, data), (1, 1), "{}", c.name);
    }
    // The attribute counts of the file: 11 enable pins, 11 data pins.
    let all = |role: fn(&liberty::Pin) -> Option<bool>| {
        lib.cells
            .iter()
            .flat_map(|c| &c.pins)
            .filter(|p| role(p) == Some(true))
            .count()
    };
    assert_eq!(all(|p| p.isolation_cell_enable_pin), 11);
    assert_eq!(all(|p| p.isolation_cell_data_pin), 11);
}

#[test]
fn sky130_level_shifters_read_their_ranges() {
    let lib = sky130();
    let cells: Vec<_> = lib.cells.iter().filter(|c| c.is_level_shifter).collect();
    assert_eq!(cells.len(), 7);
    for c in &cells {
        let pin_range = |r: fn(&liberty::Pin) -> Option<&(Num, Num)>| c.pins.iter().find_map(r);
        assert!(
            c.input_voltage_range.is_some()
                || pin_range(|p| p.input_voltage_range.as_ref()).is_some(),
            "{} has no input range",
            c.name
        );
        assert!(
            c.output_voltage_range.is_some()
                || pin_range(|p| p.output_voltage_range.as_ref()).is_some(),
            "{} has no output range",
            c.name
        );
        assert!(
            c.pins
                .iter()
                .any(|p| p.level_shifter_data_pin == Some(true)),
            "{} has no data pin",
            c.name
        );
        // Every level shifter names the supply of its input pin.
        assert!(
            c.pins.iter().any(|p| p.input_signal_level.is_some()),
            "{}",
            c.name
        );
    }
    // The values, not only their presence: all seven give 1.2 V to 2.1 V, in and out.
    for c in &cells {
        let (lo, hi) = c.input_voltage_range.as_ref().unwrap();
        assert_eq!((f(lo), f(hi)), (1.2, 2.1), "{}", c.name);
        let (lo, hi) = c.output_voltage_range.as_ref().unwrap();
        assert_eq!((f(lo), f(hi)), (1.2, 2.1), "{}", c.name);
        let named = c
            .pins
            .iter()
            .find_map(|p| p.input_signal_level.as_ref())
            .unwrap();
        assert!(
            named.value.starts_with("VPWRIN") || named.value.starts_with("LOWLVPWR"),
            "{}",
            named.value
        );
    }
    // The file has the range 7 times at the cell level and never at the pin level.
    assert_eq!(
        lib.cells
            .iter()
            .filter(|c| c.input_voltage_range.is_some())
            .count(),
        7
    );
    assert_eq!(
        lib.cells
            .iter()
            .flat_map(|c| &c.pins)
            .filter(|p| p.input_voltage_range.is_some())
            .count(),
        0
    );
    assert_eq!(
        lib.cells
            .iter()
            .flat_map(|c| &c.pins)
            .filter(|p| p.input_signal_level.is_some())
            .count(),
        7
    );
}

#[test]
fn power_down_function_reads_supply_pins() {
    let (lib, diags) = read(&in_cell(
        "pg_pin (VPWR) { pg_type : primary_power; voltage_name : VPWR; } \
         pg_pin (VGND) { pg_type : primary_ground; voltage_name : VGND; } \
         pin (Y) { direction : output; function : \"A\"; power_down_function : \"!VPWR + VGND\"; }",
    ));
    assert!(diags.is_empty(), "{diags:?}");
    let pin = &lib.cells[0].pins[0];
    let pdf = pin.power_down_function.as_ref().unwrap();
    assert_eq!(pdf.value, "!VPWR + VGND");
    let e = expr::parse(&pdf.value, pdf.span, "t.lib").unwrap();
    assert_eq!(
        e,
        expr::Expr::Or(
            Box::new(expr::Expr::Not(Box::new(expr::Expr::Var("VPWR".into())))),
            Box::new(expr::Expr::Var("VGND".into()))
        )
    );
}

#[test]
fn every_supply_function_of_the_kits_parses() {
    let lib = sky130();
    let mut n = 0;
    for p in lib.cells.iter().flat_map(|c| &c.pins) {
        if let Some(pdf) = &p.power_down_function {
            expr::parse(&pdf.value, pdf.span, "sky130.lib")
                .unwrap_or_else(|d| panic!("{}: {}", p.name, d.message));
            n += 1;
        }
    }
    // 454 lines of the file, all of them at the pin level.
    assert_eq!(n, 454);
    let mut m = 0;
    for path in rvt_libs(&craft_testdata::asap7()) {
        let lib = read_file(&path);
        // The 225 lines of the five files: pins and the `ff` or `latch` group of a cell.
        let pins = lib
            .cells
            .iter()
            .flat_map(|c| &c.pins)
            .filter_map(|p| p.power_down_function.as_ref());
        let seqs = lib
            .cells
            .iter()
            .filter_map(|c| c.seq.as_ref())
            .filter_map(|s| s.power_down_function.as_ref());
        for pdf in pins.chain(seqs) {
            expr::parse(&pdf.value, pdf.span, "asap7.lib")
                .unwrap_or_else(|d| panic!("{}: {}", pdf.value, d.message));
            m += 1;
        }
    }
    assert_eq!(m, 225);
}

#[test]
fn related_bias_pin_is_read() {
    let lib = sky130();
    let at_pg: usize = lib
        .cells
        .iter()
        .flat_map(|c| &c.pg_pins)
        .filter(|p| p.related_bias_pin.is_some())
        .count();
    let at_pin: usize = lib
        .cells
        .iter()
        .flat_map(|c| &c.pins)
        .filter(|p| p.related_bias_pin.is_some())
        .count();
    // 850 lines in the file, pg_pin and pin together.
    assert_eq!(at_pg + at_pin, 850);
    // The kit gives it on the supply pins only; the pin form is read too (see the hand-written
    // library below).
    assert_eq!((at_pg, at_pin), (850, 0));
    let inv = lib
        .cells
        .iter()
        .find(|c| c.name == "sky130_fd_sc_hd__inv_1")
        .unwrap();
    let vgnd = inv.pg_pins.iter().find(|p| p.name == "VGND").unwrap();
    assert_eq!(vgnd.related_bias_pin.as_ref().unwrap().value, "VNB");
    let vpwr = inv.pg_pins.iter().find(|p| p.name == "VPWR").unwrap();
    assert_eq!(vpwr.related_bias_pin.as_ref().unwrap().value, "VPB");
}

#[test]
fn asap7_input_signal_level_is_read() {
    let mut levels = Vec::new();
    for path in rvt_libs(&craft_testdata::asap7()) {
        for p in read_file(&path).cells.iter().flat_map(|c| &c.pins) {
            if let Some(l) = &p.input_signal_level {
                levels.push(l.value.clone());
            }
        }
    }
    assert_eq!(levels.len(), 113);
    assert!(levels.iter().all(|l| l == "VDD"), "{levels:?}");
}

#[test]
fn sky130_always_on_is_read_at_the_cell_and_the_pin() {
    let lib = sky130();
    assert_eq!(lib.cells.iter().filter(|c| c.always_on).count(), 10);
    let pins: Vec<_> = lib
        .cells
        .iter()
        .flat_map(|c| &c.pins)
        .filter_map(|p| p.always_on)
        .collect();
    assert_eq!(pins, [true, true, true]);
}

#[test]
fn sky130_pg_pins_keep_their_roles() {
    let lib = sky130();
    let count = |ty: &str| {
        lib.cells
            .iter()
            .flat_map(|c| &c.pg_pins)
            .filter(|p| p.pg_type == ty)
            .count()
    };
    assert_eq!(count("primary_power"), 435);
    assert_eq!(count("primary_ground"), 428);
    assert_eq!(count("nwell"), 428);
    assert_eq!(count("pwell"), 422);
    assert_eq!(count("backup_power"), 16);
}

#[test]
fn operating_conditions_are_read() {
    let hd = sky130();
    let [oc] = hd.operating_conditions.as_slice() else {
        panic!("{:?}", hd.operating_conditions)
    };
    assert_eq!(oc.name, "tt_025C_1v80");
    assert_eq!(f(&oc.voltage.clone().unwrap()), 1.8);
    assert_eq!(f(&oc.process.clone().unwrap()), 1.0);
    assert_eq!(f(&oc.temperature.clone().unwrap()), 25.0);
    assert_eq!(oc.tree_type.as_ref().unwrap().value, "balanced_tree");
    assert_eq!(
        hd.default_operating_conditions.as_ref().unwrap().value,
        "tt_025C_1v80"
    );

    // Every other kit library: one group each (15 ASAP7, 10 sky130 IO, 7 IHP), with its
    // voltage, and the voltage equals the nominal one where the file gives both.
    for (dir, files) in [
        (craft_testdata::asap7(), 15),
        (craft_testdata::sky130_io(), 10),
        (craft_testdata::ihp_io(), 7),
    ] {
        let paths = libs(&dir);
        assert_eq!(paths.len(), files, "{}", dir.display());
        for path in paths {
            let lib = read_file(&path);
            let [oc] = lib.operating_conditions.as_slice() else {
                panic!("{}: {:?}", path.display(), lib.operating_conditions)
            };
            let v = f(oc
                .voltage
                .as_ref()
                .unwrap_or_else(|| panic!("{}", path.display())));
            if let Some(nom) = &lib.nom_voltage {
                assert_eq!(v, f(&nom.value), "{}", path.display());
            }
            assert_eq!(
                lib.default_operating_conditions
                    .as_ref()
                    .map(|d| d.value.as_str()),
                Some(oc.name.as_str()),
                "{}",
                path.display()
            );
        }
    }
    let asap = read_file(&rvt_libs(&craft_testdata::asap7())[0]);
    assert_eq!(asap.operating_conditions[0].name, "PVT_0P7V_25C");
    assert_eq!(
        f(&asap.operating_conditions[0].voltage.clone().unwrap()),
        0.7
    );
}

const LOW_POWER: &str = r#"
library (lp) {
  delay_model : table_lookup;
  default_operating_conditions : worst;
  operating_conditions (worst) {
    calc_mode : worst;
    process : 1.5;
    process_label : "ss";
    temperature : 70;
    voltage : 4.75;
    tree_type : worst_case_tree;
  }
  power_supply () {
    default_power_rail : VDD0;
    power_rail (VDD1, 5.0);
    power_rail (VDD2, 3.3);
  }
  voltage_state_range_list (VDD) {
    voltage_state_range (normal, 0.81, 0.9, 0.99);
    voltage_state_range (under_drive, 0.665, 0.77);
    voltage_state_range (on, 0.7);
  }
  pg_current_template (my_template) {
    variable_1 : input_net_transition;
    variable_2 : total_output_net_capacitance;
    variable_3 : total_output_net_capacitance;
    variable_4 : time;
    index_1 ("100.0000, 200.0000");
    index_2 ("0.0, 0.0");
  }
  cell (ret) {
    retention_cell : my_style;
    is_macro_cell : true;
    is_decap_cell : false;
    is_tap_cell : true;
    power_cell_type : macro;
    power_gating_cell : "gate";
    antenna_diode_type : power_and_ground;
    input_voltage_range (1.0, 2.0);
    output_voltage_range ("1.0, 2.5");
    pg_pin (VDD) {
      pg_type : primary_power;
      voltage_name : VDD;
      std_cell_main_rail : true;
      related_bias_pin : VPB;
      permit_power_down : true;
      direction : input;
    }
    pg_pin (VVDD) {
      pg_type : internal_power;
      direction : output;
      switch_function : "CTL";
      pg_function : "VDD * !CTL";
    }
    dc_current (ivt1) {
      related_switch_pin : CTL;
      related_pg_pin : VDD;
      related_internal_pg_pin : VVDD;
      index_1 ("0.1, 0.2");
      index_2 ("0.3, 0.4");
      values ("1, 2, 3, 4");
    }
    retention_condition () {
      power_down_function : "!VDD+VSS";
      required_condition : "!CK * !RET";
    }
    ff ("IQ", "IQN") {
      clocked_on : "CK";
      next_state : "D";
      power_down_function : "!VDD";
    }
    pin (SAVE) {
      direction : input;
      retention_pin (save, 1);
      save_action : R;
      restore_action : F;
      always_on : true;
      power_gating_pin ("power_pin_1", 0);
    }
    pin (Q) {
      direction : output;
      function : "IQ";
      input_signal_level : VDD;
      output_signal_level : VDD1;
      isolation_cell_enable_pin : true;
      isolation_cell_data_pin : false;
      isolation_enable_condition : "en";
      level_shifter_enable_pin : false;
      level_shifter_data_pin : true;
      input_voltage_range (0.5, 1.0);
      output_voltage_range (0.5, 1.2);
      std_cell_main_rail : false;
      antenna_diode_type : ground;
      permit_power_down : false;
      alive_during_power_up : true;
      alive_during_partial_power_down : false;
      related_bias_pin : VNB;
      power_down_function : "!VDD + VSS";
      pg_function : "VDD";
      switch_function : "CTL";
    }
    bus (B) {
      bus_type : t;
      direction : output;
      related_power_pin : VDD;
      related_ground_pin : VSS;
      isolation_enable_condition : "en";
    }
  }
}
"#;

#[test]
#[allow(
    clippy::too_many_lines,
    clippy::many_single_char_names,
    reason = "one check for each construct"
)]
fn every_low_power_construct_is_read_with_its_value() {
    let (lib, diags) = read(LOW_POWER);
    assert!(
        diags.is_empty(),
        "nothing of the batch is dropped or unknown: {diags:?}"
    );
    let text = |s: &Option<Spanned<String>>| s.as_ref().unwrap().value.clone();
    // Library.
    assert_eq!(text(&lib.default_operating_conditions), "worst");
    let oc = &lib.operating_conditions[0];
    assert_eq!(oc.name, "worst");
    assert_eq!(text(&oc.calc_mode), "worst");
    assert_eq!(text(&oc.process_label), "ss");
    assert_eq!(text(&oc.tree_type), "worst_case_tree");
    assert_eq!(
        (
            f(&oc.process.clone().unwrap()),
            f(&oc.temperature.clone().unwrap()),
            f(&oc.voltage.clone().unwrap())
        ),
        (1.5, 70.0, 4.75)
    );
    let ps = lib.power_supply.as_ref().unwrap();
    assert_eq!(text(&ps.default_power_rail), "VDD0");
    let rails: Vec<_> = ps
        .power_rails
        .iter()
        .map(|r| (r.name.as_str(), f(&r.voltage)))
        .collect();
    assert_eq!(rails, [("VDD1", 5.0), ("VDD2", 3.3)]);
    let vs = &lib.voltage_state_range_lists[0];
    assert_eq!(vs.name, "VDD");
    let r = |i: usize| {
        let x = &vs.ranges[i];
        (
            x.state.as_str(),
            x.min.as_ref().map(f),
            x.nom.as_ref().map(f),
            x.max.as_ref().map(f),
        )
    };
    assert_eq!(r(0), ("normal", Some(0.81), Some(0.9), Some(0.99)));
    assert_eq!(r(1), ("under_drive", Some(0.665), None, Some(0.77)));
    assert_eq!(r(2), ("on", None, Some(0.7), None));
    let t = &lib.pg_current_templates[0];
    assert_eq!(t.name, "my_template");
    assert_eq!(
        t.variables,
        [
            "input_net_transition",
            "total_output_net_capacitance",
            "total_output_net_capacitance",
            "time"
        ]
    );
    assert_eq!(t.index.len(), 2);
    assert_eq!(f(&t.index[0][1]), 200.0);

    // Cell.
    let c = &lib.cells[0];
    assert_eq!(c.retention_cell.as_deref(), Some("my_style"));
    assert_eq!(
        (c.is_macro_cell, c.is_decap_cell, c.is_tap_cell),
        (Some(true), Some(false), Some(true))
    );
    assert_eq!(text(&c.power_cell_type), "macro");
    assert_eq!(text(&c.power_gating_cell), "gate");
    assert_eq!(text(&c.antenna_diode_type), "power_and_ground");
    let (lo, hi) = c.input_voltage_range.as_ref().unwrap();
    assert_eq!((f(lo), f(hi)), (1.0, 2.0));
    let (lo, hi) = c.output_voltage_range.as_ref().unwrap();
    assert_eq!((f(lo), f(hi)), (1.0, 2.5));
    let rc = c.retention_condition.as_ref().unwrap();
    assert_eq!(text(&rc.power_down_function), "!VDD+VSS");
    assert_eq!(text(&rc.required_condition), "!CK * !RET");
    let dc = &c.dc_current[0];
    assert_eq!(dc.table.template, "ivt1");
    assert_eq!(text(&dc.related_switch_pin), "CTL");
    assert_eq!(text(&dc.related_pg_pin), "VDD");
    assert_eq!(text(&dc.related_internal_pg_pin), "VVDD");
    assert_eq!(dc.table.index.len(), 2);
    assert_eq!(
        dc.table.values.iter().map(f).collect::<Vec<_>>(),
        [1.0, 2.0, 3.0, 4.0]
    );
    assert_eq!(text(&c.seq.as_ref().unwrap().power_down_function), "!VDD");

    // pg_pin.
    let vdd = &c.pg_pins[0];
    assert_eq!(vdd.std_cell_main_rail, Some(true));
    assert_eq!(vdd.permit_power_down, Some(true));
    assert_eq!(text(&vdd.related_bias_pin), "VPB");
    assert_eq!(text(&vdd.direction), "input");
    let vv = &c.pg_pins[1];
    assert_eq!(vv.pg_type, "internal_power");
    assert_eq!(text(&vv.switch_function), "CTL");
    assert_eq!(text(&vv.pg_function), "VDD * !CTL");
    assert_eq!(vv.std_cell_main_rail, None);

    // Pins.
    let save = &c.pins[0];
    let (class, off) = save.retention_pin.as_ref().unwrap();
    assert_eq!((class.value.as_str(), off.value.as_str()), ("save", "1"));
    assert_eq!(text(&save.save_action), "R");
    assert_eq!(text(&save.restore_action), "F");
    assert_eq!(save.always_on, Some(true));
    let (class, level) = save.power_gating_pin.as_ref().unwrap();
    assert_eq!(
        (class.value.as_str(), level.value.as_str()),
        ("power_pin_1", "0")
    );
    let q = &c.pins[1];
    assert_eq!(text(&q.input_signal_level), "VDD");
    assert_eq!(text(&q.output_signal_level), "VDD1");
    assert_eq!(q.isolation_cell_enable_pin, Some(true));
    assert_eq!(q.isolation_cell_data_pin, Some(false));
    assert_eq!(text(&q.isolation_enable_condition), "en");
    assert_eq!(q.level_shifter_enable_pin, Some(false));
    assert_eq!(q.level_shifter_data_pin, Some(true));
    let (lo, hi) = q.input_voltage_range.as_ref().unwrap();
    assert_eq!((f(lo), f(hi)), (0.5, 1.0));
    let (lo, hi) = q.output_voltage_range.as_ref().unwrap();
    assert_eq!((f(lo), f(hi)), (0.5, 1.2));
    assert_eq!(q.std_cell_main_rail, Some(false));
    assert_eq!(text(&q.antenna_diode_type), "ground");
    assert_eq!(q.permit_power_down, Some(false));
    assert_eq!(q.alive_during_power_up, Some(true));
    assert_eq!(q.alive_during_partial_power_down, Some(false));
    assert_eq!(text(&q.related_bias_pin), "VNB");
    assert_eq!(text(&q.power_down_function), "!VDD + VSS");
    assert_eq!(text(&q.pg_function), "VDD");
    assert_eq!(text(&q.switch_function), "CTL");
    // A pin that does not give an attribute has none.
    assert_eq!(save.isolation_cell_enable_pin, None);
    assert_eq!(save.input_voltage_range, None);

    // Bus.
    let b = &c.buses[0].attrs;
    assert_eq!(b.related_power_pin.as_deref(), Some("VDD"));
    assert_eq!(b.related_ground_pin.as_deref(), Some("VSS"));
    assert_eq!(text(&b.isolation_enable_condition), "en");
}

#[test]
fn bundle_takes_the_supply_attributes_of_a_pin() {
    let (lib, diags) = read(&in_cell(
        "bundle (B) { members (a, b); direction : output; related_power_pin : VDD; \
         related_ground_pin : VSS; isolation_enable_condition : \"en\"; }",
    ));
    assert!(diags.is_empty(), "{diags:?}");
    let b = &lib.cells[0].buses[0].attrs;
    assert_eq!(b.related_power_pin.as_deref(), Some("VDD"));
    assert_eq!(b.related_ground_pin.as_deref(), Some("VSS"));
    assert_eq!(b.isolation_enable_condition.as_ref().unwrap().value, "en");
}

#[test]
#[allow(clippy::too_many_lines, reason = "one row for each construct")]
fn low_power_constructs_are_supported() {
    let supported = [
        ("library", "operating_conditions"),
        ("library", "default_operating_conditions"),
        ("library", "power_supply"),
        ("library", "voltage_state_range_list"),
        ("library", "pg_current_template"),
        ("operating_conditions", "process"),
        ("operating_conditions", "temperature"),
        ("operating_conditions", "voltage"),
        ("operating_conditions", "tree_type"),
        ("operating_conditions", "process_label"),
        ("operating_conditions", "calc_mode"),
        ("power_supply", "default_power_rail"),
        ("power_supply", "power_rail"),
        ("voltage_state_range_list", "voltage_state_range"),
        ("pg_current_template", "variable_1"),
        ("pg_current_template", "variable_4"),
        ("pg_current_template", "index_1"),
        ("pg_current_template", "index_4"),
        ("cell", "input_voltage_range"),
        ("cell", "output_voltage_range"),
        ("cell", "retention_condition"),
        ("cell", "power_cell_type"),
        ("cell", "power_gating_cell"),
        ("cell", "is_macro_cell"),
        ("cell", "is_decap_cell"),
        ("cell", "is_tap_cell"),
        ("cell", "antenna_diode_type"),
        ("cell", "dc_current"),
        ("cell", "is_isolation_cell"),
        ("cell", "is_clock_isolation_cell"),
        ("cell", "is_level_shifter"),
        ("cell", "level_shifter_type"),
        ("cell", "always_on"),
        ("cell", "retention_cell"),
        ("cell", "switch_cell_type"),
        ("retention_condition", "power_down_function"),
        ("retention_condition", "required_condition"),
        ("dc_current", "related_switch_pin"),
        ("dc_current", "related_pg_pin"),
        ("dc_current", "related_internal_pg_pin"),
        ("dc_current", "index_1"),
        ("dc_current", "index_2"),
        ("dc_current", "values"),
        ("pg_pin", "pg_type"),
        ("pg_pin", "voltage_name"),
        ("pg_pin", "direction"),
        ("pg_pin", "related_bias_pin"),
        ("pg_pin", "std_cell_main_rail"),
        ("pg_pin", "permit_power_down"),
        ("pg_pin", "switch_function"),
        ("pg_pin", "pg_function"),
        ("ff", "power_down_function"),
        ("latch", "power_down_function"),
        ("pin", "related_power_pin"),
        ("pin", "related_ground_pin"),
        ("pin", "related_bias_pin"),
        ("pin", "power_down_function"),
        ("pin", "pg_function"),
        ("pin", "switch_function"),
        ("pin", "isolation_cell_enable_pin"),
        ("pin", "isolation_cell_data_pin"),
        ("pin", "isolation_enable_condition"),
        ("pin", "level_shifter_enable_pin"),
        ("pin", "level_shifter_data_pin"),
        ("pin", "input_voltage_range"),
        ("pin", "output_voltage_range"),
        ("pin", "input_signal_level"),
        ("pin", "output_signal_level"),
        ("pin", "always_on"),
        ("pin", "retention_pin"),
        ("pin", "save_action"),
        ("pin", "restore_action"),
        ("pin", "std_cell_main_rail"),
        ("pin", "antenna_diode_type"),
        ("pin", "power_gating_pin"),
        ("pin", "permit_power_down"),
        ("pin", "alive_during_power_up"),
        ("pin", "alive_during_partial_power_down"),
        ("bus", "related_power_pin"),
        ("bus", "related_ground_pin"),
        ("bus", "isolation_enable_condition"),
        ("bundle", "related_power_pin"),
        ("bundle", "related_ground_pin"),
        ("bundle", "isolation_enable_condition"),
    ];
    for (context, name) in supported {
        let c = liberty::constructs::find(context, name)
            .unwrap_or_else(|| panic!("no row for {context} {name}"));
        assert_eq!(c.support, Support::Supported, "{context} {name}");
    }
    // What the model cannot hold yet stays classified with a note.
    for (context, name) in [
        ("cell", "pg_setting_definition"),
        ("cell", "ground_input_voltage_range"),
        ("cell", "ground_output_voltage_range"),
        ("pg_pin", "user_pg_type"),
        ("pg_pin", "physical_connection"),
        ("pin", "switch_pin"),
        ("pin", "restore_condition"),
        ("pin", "save_condition"),
        ("pin", "restore_edge_type"),
        ("pin", "antenna_diode_related_power_pins"),
        ("pin", "input_signal_level_low"),
        ("operating_conditions", "parameteri"),
        ("operating_conditions", "power_rail"),
        ("bus", "retention_condition"),
        ("ff_bank", "power_down_function"),
        ("statetable", "power_down_function"),
    ] {
        let c = liberty::constructs::find(context, name)
            .unwrap_or_else(|| panic!("no row for {context} {name}"));
        assert_eq!(c.support, Support::Ignored, "{context} {name}");
        assert!(!c.note.is_empty(), "{context} {name}");
    }
}

/// An attribute with a value of the wrong type or arity: `LIB0007` naming the attribute.
#[test]
#[allow(clippy::too_many_lines, reason = "one case for each attribute")]
fn a_wrong_value_gives_lib0007_naming_the_attribute() {
    let in_pin = |s: &str| in_cell(&format!("pin (a) {{ direction : input; {s} }}"));
    let in_pg = |s: &str| in_cell(&format!("pg_pin (v) {{ pg_type : primary_power; {s} }}"));
    let in_lib = |s: &str| format!("library (l) {{ delay_model : table_lookup; {s} }}");
    let cases: Vec<(&str, String)> = vec![
        ("is_macro_cell", in_cell("is_macro_cell : maybe;")),
        ("is_decap_cell", in_cell("is_decap_cell : 3;")),
        ("is_tap_cell", in_cell("is_tap_cell : yes;")),
        ("input_voltage_range", in_cell("input_voltage_range (1.0);")),
        (
            "output_voltage_range",
            in_cell("output_voltage_range (1.0, x);"),
        ),
        ("input_voltage_range", in_cell("input_voltage_range : 1.0;")),
        (
            "input_voltage_range",
            in_pin("input_voltage_range (1, 2, 3);"),
        ),
        ("output_voltage_range", in_pin("output_voltage_range : 2;")),
        (
            "isolation_cell_enable_pin",
            in_pin("isolation_cell_enable_pin : maybe;"),
        ),
        (
            "isolation_cell_data_pin",
            in_pin("isolation_cell_data_pin : 1;"),
        ),
        (
            "level_shifter_enable_pin",
            in_pin("level_shifter_enable_pin : on;"),
        ),
        (
            "level_shifter_data_pin",
            in_pin("level_shifter_data_pin : on;"),
        ),
        ("always_on", in_pin("always_on : sometimes;")),
        ("std_cell_main_rail", in_pin("std_cell_main_rail : 2;")),
        ("permit_power_down", in_pin("permit_power_down : x;")),
        (
            "alive_during_power_up",
            in_pin("alive_during_power_up : x;"),
        ),
        (
            "alive_during_partial_power_down",
            in_pin("alive_during_partial_power_down : x;"),
        ),
        ("retention_pin", in_pin("retention_pin (save);")),
        ("retention_pin", in_pin("retention_pin : save;")),
        ("power_gating_pin", in_pin("power_gating_pin (a, b, c);")),
        ("std_cell_main_rail", in_pg("std_cell_main_rail : x;")),
        ("permit_power_down", in_pg("permit_power_down : x;")),
        (
            "operating_conditions",
            "library (l) { delay_model : table_lookup; operating_conditions () { } }".to_owned(),
        ),
        (
            "voltage",
            in_lib("operating_conditions (o) { voltage : high; }"),
        ),
        (
            "process",
            in_lib("operating_conditions (o) { process : x; }"),
        ),
        (
            "temperature",
            in_lib("operating_conditions (o) { temperature : hot; }"),
        ),
        (
            "power_rail",
            in_lib("power_supply () { power_rail (VDD1); }"),
        ),
        (
            "power_rail",
            in_lib("power_supply () { power_rail (VDD1, high); }"),
        ),
        ("power_supply", in_lib("power_supply (x) { }")),
        (
            "voltage_state_range",
            in_lib("voltage_state_range_list (VDD) { voltage_state_range (on); }"),
        ),
        (
            "voltage_state_range",
            in_lib("voltage_state_range_list (VDD) { voltage_state_range (on, 1, 2, 3, 4); }"),
        ),
        (
            "voltage_state_range",
            in_lib("voltage_state_range_list (VDD) { voltage_state_range (on, high); }"),
        ),
        (
            "index_1",
            in_lib("pg_current_template (t) { index_1 (\"1, x\"); }"),
        ),
        ("values", in_cell("dc_current (t) { values (\"1, x\"); }")),
        (
            "related_pg_pin",
            in_cell("dc_current (t) { related_pg_pin (a, b); }"),
        ),
        (
            "retention_condition",
            in_cell("retention_condition (x) { }"),
        ),
        (
            "power_down_function",
            in_cell("retention_condition () { power_down_function ( a ); }"),
        ),
    ];
    for (name, src) in cases {
        let errors = read_err(&src);
        let d = errors
            .iter()
            .find(|d| d.code().as_str() == "LIB0007")
            .unwrap_or_else(|| panic!("`{name}` in {src}: {errors:?}"));
        assert!(
            d.message.contains(&format!("`{name}`")),
            "{name}: {}",
            d.message
        );
    }
}

#[test]
fn the_reasons_name_the_value() {
    let errors = read_err(&in_cell("input_voltage_range (1.0);"));
    let d = errors
        .iter()
        .find(|d| d.code().as_str() == "LIB0007")
        .unwrap();
    assert!(
        d.message.contains("expected `(low, high)`, two numbers"),
        "{}",
        d.message
    );
    let errors = read_err(&in_cell("is_macro_cell : maybe;"));
    let d = errors
        .iter()
        .find(|d| d.code().as_str() == "LIB0007")
        .unwrap();
    assert!(
        d.message.contains("`maybe` is not `true` or `false`"),
        "{}",
        d.message
    );
    let errors = read_err(
        "library (l) { delay_model : table_lookup; \
         voltage_state_range_list (VDD) { voltage_state_range (on, 1, 2, 3, 4); } }",
    );
    let d = errors
        .iter()
        .find(|d| d.code().as_str() == "LIB0007")
        .unwrap();
    assert!(
        d.message.contains("(pg_state, min, nom, max)"),
        "{}",
        d.message
    );
}

#[test]
fn a_group_given_twice_is_lib0007() {
    let errors = read_err(&in_cell(
        "retention_condition () { } retention_condition () { }",
    ));
    let d = errors
        .iter()
        .find(|d| d.code().as_str() == "LIB0007")
        .unwrap();
    assert!(
        d.message
            .contains("a cell can have only one `retention_condition` group"),
        "{}",
        d.message
    );
    let errors = read_err(
        "library (l) { delay_model : table_lookup; power_supply () { } power_supply () { } }",
    );
    let d = errors
        .iter()
        .find(|d| d.code().as_str() == "LIB0007")
        .unwrap();
    assert!(
        d.message
            .contains("a library can have only one `power_supply` group"),
        "{}",
        d.message
    );
}

#[test]
fn a_dc_current_table_is_checked_against_its_indices() {
    let errors = read_err(&in_cell(
        "dc_current (t) { index_1 (\"1, 2\"); index_2 (\"1, 2\"); values (\"1, 2, 3\"); }",
    ));
    let d = errors
        .iter()
        .find(|d| d.code().as_str() == "LIB0009")
        .unwrap();
    assert!(
        d.message
            .contains("table has 3 values but its indices need 4"),
        "{}",
        d.message
    );
}

#[test]
fn the_constructs_the_model_cannot_hold_are_still_noted() {
    let (_, diags) = read(&in_cell(
        "pg_setting_definition (s) { } \
         pg_pin (v) { pg_type : primary_power; user_pg_type : x; physical_connection : device_layer; }",
    ));
    let notes: Vec<&str> = diags
        .iter()
        .filter(|d| d.code().as_str() == "LIB0005")
        .map(|d| d.message.as_str())
        .collect();
    for name in [
        "pg_setting_definition",
        "user_pg_type",
        "physical_connection",
    ] {
        assert!(notes.iter().any(|m| m.contains(name)), "{name}: {notes:?}");
    }
}
