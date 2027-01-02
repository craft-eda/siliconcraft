//! The declared Vt class of each Liberty file (`build_multi_vt`): stored on the cells of the
//! file, checked against the implant layers of the LEF obstructions, and part of the input hash.
#![allow(clippy::unwrap_used, reason = "test code")]

use craft_api::diag::Diagnostic;
use sc_libbuild::{FitKnobs, LibInputs, SourceFile, TechRc, build_multi_rc, build_multi_vt};

const TECH: &str = "VERSION 5.8 ;\nBUSBITCHARS \"[]\" ;\nDIVIDERCHAR \"/\" ;\nUNITS\n DATABASE MICRONS 1000 ;\nEND UNITS\nMANUFACTURINGGRID 0.005 ;\nLAYER m1\n TYPE ROUTING ;\n DIRECTION HORIZONTAL ;\n PITCH 0.2 ;\n WIDTH 0.1 ;\nEND m1\nLAYER IA\n TYPE IMPLANT ;\nEND IA\nLAYER IB\n TYPE IMPLANT ;\nEND IB\nSITE unit\n CLASS CORE ;\n SIZE 0.2 BY 1 ;\nEND unit\nEND LIBRARY\n";

const UNITS: &str = "time_unit : \"1ps\"; capacitive_load_unit (1,ff); voltage_unit : \"1V\"; current_unit : \"1mA\"; leakage_power_unit : \"1nW\"; pulling_resistance_unit : \"1kohm\"; slew_lower_threshold_pct_rise : 10; slew_upper_threshold_pct_rise : 90; slew_lower_threshold_pct_fall : 10; slew_upper_threshold_pct_fall : 90; slew_derate_from_library : 1;";

/// A macro of the cell LEF; `implant` is the layer of its obstruction, if any.
fn lef_macro(name: &str, implant: Option<&str>) -> String {
    let obs = implant.map_or(String::new(), |l| {
        format!(" OBS\n LAYER {l} ;\n RECT 0 0 1 1 ;\n END\n")
    });
    format!(
        "MACRO {name}\n CLASS CORE ;\n SIZE 1 BY 1 ;\n SITE unit ;\n PIN A\n DIRECTION INPUT ;\n USE SIGNAL ;\n END A\n PIN Y\n DIRECTION OUTPUT ;\n USE SIGNAL ;\n END Y\n{obs}END {name}\n"
    )
}

/// A Liberty file with one inverter `name`.
fn lib(name: &str) -> String {
    let tab = "values (\"5, 6\", \"7, 8\")";
    format!(
        "library ({name}) {{ delay_model : table_lookup; {UNITS}\n\
         lu_table_template (t) {{ variable_1 : input_net_transition; variable_2 : total_output_net_capacitance; index_1 (\"1, 2\"); index_2 (\"1, 2\"); }}\n\
         cell ({name}) {{ cell_leakage_power : 3; \
         pin (A) {{ direction : input; capacitance : 2; }} \
         pin (Y) {{ direction : output; function : \"!A\"; timing () {{ related_pin : \"A\"; timing_sense : negative_unate; \
         cell_rise (t) {{ {tab}; }} cell_fall (t) {{ {tab}; }} rise_transition (t) {{ {tab}; }} fall_transition (t) {{ {tab}; }} }} }} }} }}\n"
    )
}

fn file(path: &str, text: &str) -> SourceFile {
    SourceFile {
        path: path.into(),
        bytes: text.as_bytes().to_vec(),
    }
}

/// Cells `a` (file one) and `b` (file two) with the implant layers `ia` and `ib` in their LEF.
fn build(
    (ia, ib): (Option<&str>, Option<&str>),
    labels: &[&str],
) -> Result<sc_libbuild::Built, Vec<Diagnostic>> {
    let lef = format!("{}{}", lef_macro("a", ia), lef_macro("b", ib));
    let inputs = LibInputs {
        liberty: file("a.lib", &lib("a")),
        tech_lef: file("t.tlef", TECH),
        cell_lefs: vec![file("c.lef", &lef)],
    };
    let labels: Vec<String> = labels.iter().map(|s| (*s).to_owned()).collect();
    build_multi_vt(
        &inputs,
        &[file("b.lib", &lib("b"))],
        &FitKnobs::default(),
        &TechRc::default(),
        &labels,
        "test",
    )
}

fn class<'a>(b: &'a sc_libbuild::Built, name: &str) -> Option<&'a str> {
    b.library
        .masters
        .iter()
        .find(|m| m.name == name)
        .unwrap()
        .vt_class
        .as_deref()
}

/// The diagnostics of the Vt labels, whatever notes the build has besides.
fn vt_diags(d: Vec<Diagnostic>) -> Vec<Diagnostic> {
    d.into_iter()
        .filter(|d| matches!(d.code().as_str(), "LB0158" | "LB0159"))
        .collect()
}

fn vt_codes(d: &[Diagnostic]) -> Vec<String> {
    codes(&vt_diags(d.to_vec()))
}

fn codes(d: &[Diagnostic]) -> Vec<String> {
    d.iter()
        .map(|d| format!("{}: {}", d.code().as_str(), d.message))
        .collect()
}

#[test]
fn the_label_of_a_file_is_stored_on_its_cells_where_the_lef_has_no_implants() {
    let b = build((None, None), &["R", "L"]).unwrap();
    assert_eq!(class(&b, "a"), Some("R"));
    assert_eq!(class(&b, "b"), Some("L"));
    assert!(vt_codes(&b.diags).is_empty(), "{:?}", codes(&b.diags));
}

#[test]
fn without_labels_no_class_is_stored_and_the_hash_is_that_of_a_build_without_the_parameter() {
    let b = build((None, None), &[]).unwrap();
    assert_eq!(class(&b, "a"), None);
    assert_eq!(class(&b, "b"), None);
    let lef = format!("{}{}", lef_macro("a", None), lef_macro("b", None));
    let inputs = LibInputs {
        liberty: file("a.lib", &lib("a")),
        tech_lef: file("t.tlef", TECH),
        cell_lefs: vec![file("c.lef", &lef)],
    };
    let plain = build_multi_rc(
        &inputs,
        &[file("b.lib", &lib("b"))],
        &FitKnobs::default(),
        &TechRc::default(),
        "test",
    )
    .unwrap();
    assert_eq!(plain.input_hash, b.input_hash);
    assert_eq!(plain.digest, b.digest);
    let labelled = build((None, None), &["R", "L"]).unwrap();
    assert_ne!(labelled.input_hash, b.input_hash);
    let other = build((None, None), &["R", "SL"]).unwrap();
    assert_ne!(labelled.input_hash, other.input_hash);
}

#[test]
fn labels_must_be_one_for_each_file_and_not_empty() {
    let e = build((None, None), &["R"]).unwrap_err();
    let e = vt_diags(e);
    assert_eq!(e.len(), 1, "{:?}", codes(&e));
    assert_eq!(e[0].code().as_str(), "LB0158");
    assert!(
        e[0].message
            .contains("1 Vt class labels for 2 Liberty files"),
        "{}",
        e[0].message
    );
    let e = build((None, None), &["R", " "]).unwrap_err();
    assert_eq!(e[0].code().as_str(), "LB0158");
    assert!(
        e[0].message.contains("label of Liberty file 2 is empty"),
        "{}",
        e[0].message
    );
}

#[test]
fn labels_that_agree_with_the_implant_layers_are_quiet() {
    let b = build((Some("IA"), Some("IB")), &["R", "L"]).unwrap();
    assert_eq!(class(&b, "a"), Some("R"));
    assert!(vt_codes(&b.diags).is_empty(), "{:?}", codes(&b.diags));
}

#[test]
fn two_labels_over_one_implant_set_are_lb0159() {
    let e = build((Some("IA"), Some("IA")), &["R", "L"]).unwrap_err();
    let e = vt_diags(e);
    assert_eq!(e.len(), 1, "{:?}", codes(&e));
    assert_eq!(e[0].code().as_str(), "LB0159");
    assert!(
        e[0].message
            .contains("classes `L` and `R` have the same implant layers (IA)"),
        "{}",
        e[0].message
    );
}

#[test]
fn one_label_over_two_implant_sets_is_lb0159() {
    // Both files are one class `R`, but their cells have other implant layers.
    let e = build((Some("IA"), Some("IB")), &["R", "R"]).unwrap_err();
    let e = vt_diags(e);
    assert_eq!(e.len(), 1, "{:?}", codes(&e));
    assert_eq!(e[0].code().as_str(), "LB0159");
    assert!(
        e[0].message
            .contains("cells of Vt class `R` have different implant layers (IA, IB)"),
        "{}",
        e[0].message
    );
}
