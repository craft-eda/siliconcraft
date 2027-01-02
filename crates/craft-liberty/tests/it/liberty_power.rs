//! The Liberty reader keeps the power data: units, leakage and internal power.
#![allow(clippy::unwrap_used, reason = "test code")]

use craft_liberty::{self as liberty, Library};
use craft_testdata::sky130_hd;

fn sky130() -> Library {
    let path = sky130_hd().join("sky130_fd_sc_hd__tt_025C_1v80.lib");
    let src = std::fs::read(path).unwrap();
    liberty::read(&src, "sky130.lib").unwrap().0
}

fn read(src: &str) -> (Library, Vec<craft_api::diag::Diagnostic>) {
    liberty::read(src.as_bytes(), "t.lib").unwrap()
}

#[test]
fn sky130_inv_power_reads() {
    let lib = sky130();
    assert_eq!(
        lib.nom_voltage.as_ref().unwrap().value.text.as_ref(),
        "1.8000000000"
    );
    let unit = &lib.leakage_power_unit.as_ref().unwrap().value;
    assert_eq!((unit.0.value, unit.1.as_str()), (1.0, "nW"));
    let tpl = lib
        .templates
        .iter()
        .find(|t| t.name == "power_outputs_1")
        .unwrap();
    assert!(tpl.power);
    assert!(
        lib.templates
            .iter()
            .any(|t| t.name == "power_inputs_1" && t.power)
    );
    assert!(
        !lib.templates
            .iter()
            .find(|t| t.name == "del_1_7_7")
            .unwrap()
            .power
    );

    let inv = lib
        .cells
        .iter()
        .find(|c| c.name == "sky130_fd_sc_hd__inv_1")
        .unwrap();
    assert_eq!(
        inv.cell_leakage_power.as_ref().unwrap().text.as_ref(),
        "0.0053266820"
    );
    let groups: Vec<(Option<&str>, &str)> = inv
        .leakage
        .iter()
        .map(|g| (g.when.as_deref(), g.value.text.as_ref()))
        .collect();
    assert_eq!(
        groups,
        [(Some("A"), "0.0104575000"), (Some("!A"), "0.0001958000")]
    );
    assert!(inv.leakage.iter().all(|g| g.related_pg_pin.is_none()));

    let y = inv.pins.iter().find(|p| p.name == "Y").unwrap();
    let [ip] = &y.internal_power[..] else {
        panic!("one internal_power group: {:?}", y.internal_power.len());
    };
    assert_eq!(ip.related_pin, ["A"]);
    assert_eq!(ip.when, None);
    assert!(ip.power.is_none());
    let rise = ip.rise.as_ref().unwrap();
    assert_eq!(rise.template, "power_outputs_1");
    assert_eq!(rise.index.len(), 2);
    assert_eq!(rise.index[0].len(), 7);
    assert_eq!(rise.index[0][1].text.as_ref(), "0.0230505800");
    assert_eq!(rise.index[1][6].text.as_ref(), "0.1812843000");
    assert_eq!(rise.values.len(), 49);
    assert_eq!(rise.values[0].text.as_ref(), "0.0077341000");
    assert_eq!(rise.values[48].text.as_ref(), "0.2963656000");
    let fall = ip.fall.as_ref().unwrap();
    assert_eq!(fall.values[0].text.as_ref(), "-0.0020153000");
    assert_eq!(fall.values[48].text.as_ref(), "-0.2941599000");
    let a = inv.pins.iter().find(|p| p.name == "A").unwrap();
    assert_eq!(a.internal_power.len(), 0);
}

const SMALL: &str = r#"library (p) {
  delay_model : table_lookup;
  nom_voltage : 0.7;
  nom_temperature : -40;
  leakage_power_unit : "100pW";
  power_lut_template (pt) { variable_1 : input_transition_time; index_1 ("1, 2"); }
  cell (c) {
    cell_leakage_power : 3.5;
    leakage_power () { value : 1.25; when : "A & B"; related_pg_pin : VDD; }
    pin (Y) {
      direction : output;
      internal_power () {
        related_pin : "A B";
        when : "C";
        related_pg_pin : VDD;
        power (pt) { index_1 ("1, 2"); values ("0.5, 0.75"); }
      }
    }
  }
}"#;

#[test]
fn power_attributes_are_read_with_their_text() {
    let (lib, diags) = read(SMALL);
    assert_eq!(lib.nom_voltage.as_ref().unwrap().value.value, 0.7);
    assert_eq!(lib.nom_temperature.as_ref().unwrap().value.value, -40.0);
    let u = &lib.leakage_power_unit.as_ref().unwrap().value;
    assert_eq!((u.0.text.as_ref(), u.1.as_str()), ("100", "pW"));
    let tpl = &lib.templates[0];
    assert!(tpl.power);
    assert_eq!(tpl.variables, ["input_transition_time"]);
    assert_eq!(tpl.index[0].len(), 2);
    let c = &lib.cells[0];
    assert_eq!(c.cell_leakage_power.as_ref().unwrap().value, 3.5);
    assert_eq!(c.leakage.len(), 1);
    assert_eq!(c.leakage[0].when.as_deref(), Some("A & B"));
    assert_eq!(c.leakage[0].related_pg_pin.as_deref(), Some("VDD"));
    let ip = &c.pins[0].internal_power[0];
    assert_eq!(ip.related_pin, ["A", "B"]);
    assert_eq!(ip.when.as_deref(), Some("C"));
    assert_eq!(ip.related_pg_pin.as_deref(), Some("VDD"));
    assert!(ip.rise.is_none() && ip.fall.is_none());
    assert_eq!(ip.power.as_ref().unwrap().values.len(), 2);
    assert!(
        diags
            .iter()
            .all(|d| !matches!(d.code().as_str(), "LIB0005" | "LIB0006" | "LIB0007")),
        "{diags:?}"
    );
}

#[test]
fn default_cell_leakage_power_is_kept() {
    let (lib, diags) = read(
        "library (p) { default_cell_leakage_power : 0.5; cell (c) { pin (A) { direction : input; } } }",
    );
    let d = lib.default_cell_leakage_power.as_ref().unwrap();
    assert_eq!(d.value.value, 0.5);
    assert!(
        diags
            .iter()
            .all(|d| !d.message.contains("default_cell_leakage_power")),
        "{diags:?}"
    );
    assert!(sky130().default_cell_leakage_power.is_some());
    let (none, _) = read("library (p) { cell (c) { pin (A) { direction : input; } } }");
    assert!(none.default_cell_leakage_power.is_none());
}

#[test]
fn a_cell_without_power_data_has_none_not_zero() {
    let (lib, _) = read("library (p) { cell (c) { pin (A) { direction : input; } } }");
    assert!(lib.nom_voltage.is_none());
    assert!(lib.leakage_power_unit.is_none());
    let c = &lib.cells[0];
    assert!(c.cell_leakage_power.is_none());
    assert_eq!(c.leakage.len(), 0);
}

#[test]
fn internal_power_without_related_pin_is_kept() {
    let (lib, diags) = read(
        r#"library (p) { cell (c) { pin (Y) { direction : output;
            internal_power () { rise_power (t) { values ("1.0"); } } } } }"#,
    );
    let ips = &lib.cells[0].pins[0].internal_power;
    assert_eq!(ips.len(), 1);
    assert_eq!(ips[0].related_pin.len(), 0);
    assert_eq!(ips[0].rise.as_ref().unwrap().values[0].value, 1.0);
    assert!(
        diags.iter().all(|d| d.code().as_str() != "LIB0007"),
        "{diags:?}"
    );
}

#[test]
fn bad_power_values_have_their_own_codes() {
    for (body, code) in [
        ("leakage_power_unit : \"nW\";", "LIB0007"),
        ("leakage_power_unit : \"1 nW\";", "LIB0007"),
        ("nom_voltage : high;", "LIB0007"),
        ("nom_temperature : high;", "LIB0007"),
        ("cell (c) { cell_leakage_power : x; }", "LIB0007"),
        ("cell (c) { leakage_power () { when : \"A\"; } }", "LIB0015"),
        (
            "cell (c) { pin (Y) { internal_power () { rise_power (t) { values (\"1\"); } \
             rise_power (t) { values (\"2\"); } } } }",
            "LIB0016",
        ),
        (
            "cell (c) { pin (Y) { internal_power () { power (t) { index_1 (\"1, 2\"); \
             values (\"1\"); } } } }",
            "LIB0009",
        ),
    ] {
        let src = format!("library (p) {{ {body} }}");
        let d = liberty::read(src.as_bytes(), "t.lib").unwrap_err();
        let codes: Vec<&str> = d
            .iter()
            .filter(|d| d.severity() == craft_api::diag::Severity::Error)
            .map(|d| d.code().as_str())
            .collect();
        assert_eq!(codes, [code], "{body}: {d:?}");
    }
}

#[test]
fn a_three_dimensional_power_table_is_kept() {
    let (lib, diags) = read(
        r#"library (p) {
  power_lut_template (t3) {
    variable_1 : input_transition_time;
    variable_2 : total_output_net_capacitance;
    variable_3 : input_transition_time;
    index_1 ("1, 2"); index_2 ("3, 4"); index_3 ("5, 6");
  }
  cell (c) { pin (Y) { internal_power () {
    rise_power (t3) {
      index_1 ("1, 2"); index_2 ("3, 4"); index_3 ("5, 6");
      values ("1, 2", "3, 4", "5, 6", "7, 8");
    } } } } }"#,
    );
    assert_eq!(lib.templates[0].variables.len(), 3);
    assert_eq!(lib.templates[0].index.len(), 3);
    let t = lib.cells[0].pins[0].internal_power[0]
        .rise
        .as_ref()
        .unwrap();
    assert_eq!(t.index.len(), 3);
    assert_eq!(t.index[2][1].text.as_ref(), "6");
    assert_eq!(t.values.len(), 8);
    assert_eq!(t.values[7].value, 8.0);
    assert!(
        diags.iter().all(|d| d.code().as_str() != "LIB0009"),
        "{diags:?}"
    );
    let bad = liberty::read(
        br#"library (p) { cell (c) { pin (Y) { internal_power () { power (t) {
            index_1 ("1, 2"); index_2 ("1, 2"); index_3 ("1, 2"); values ("1, 2"); } } } } }"#,
        "t.lib",
    )
    .unwrap_err();
    assert_eq!(bad[0].code().as_str(), "LIB0009");
}

#[test]
fn power_constructs_are_supported() {
    use craft_format::coverage::Support;
    for (ctx, name) in [
        ("library", "nom_voltage"),
        ("library", "nom_temperature"),
        ("library", "leakage_power_unit"),
        ("library", "default_cell_leakage_power"),
        ("library", "power_lut_template"),
        ("power_lut_template", "variable_1"),
        ("power_lut_template", "index_1"),
        ("cell", "cell_leakage_power"),
        ("cell", "leakage_power"),
        ("leakage_power", "value"),
        ("leakage_power", "when"),
        ("leakage_power", "related_pg_pin"),
        ("pin", "internal_power"),
        ("internal_power", "related_pin"),
        ("internal_power", "when"),
        ("internal_power", "related_pg_pin"),
        ("internal_power", "rise_power"),
        ("internal_power", "fall_power"),
        ("internal_power", "power"),
        ("rise_power", "values"),
        ("rise_power", "index_3"),
        ("power", "index_3"),
        ("fall_power", "index_3"),
        ("power_lut_template", "index_3"),
        ("power_lut_template", "variable_3"),
        ("fall_power", "index_1"),
        ("power", "index_2"),
    ] {
        let row = liberty::constructs::find(ctx, name).unwrap_or_else(|| panic!("{ctx} {name}"));
        assert_eq!(row.support, Support::Supported, "{ctx} {name}");
    }
}
