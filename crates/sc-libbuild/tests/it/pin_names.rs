//! A cell whose Liberty and LEF pin names differ is left out of the library (`LB0174`), with no
//! reference to it left in the masters, families, footprints or Vt class counts.
#![allow(clippy::unwrap_used, reason = "test code")]

use std::fmt::Write;

use craft_api::diag::Severity;
use sc_libbuild::{FitKnobs, LibInputs, SourceFile, TechRc, build_multi_vt};

const TECH: &str = "VERSION 5.8 ;\nBUSBITCHARS \"[]\" ;\nDIVIDERCHAR \"/\" ;\nUNITS\n DATABASE MICRONS 1000 ;\nEND UNITS\nMANUFACTURINGGRID 0.005 ;\nLAYER m1\n TYPE ROUTING ;\n DIRECTION HORIZONTAL ;\n PITCH 0.2 ;\n WIDTH 0.1 ;\nEND m1\nSITE unit\n CLASS CORE ;\n SIZE 0.2 BY 1 ;\nEND unit\nEND LIBRARY\n";

const UNITS: &str = "time_unit : \"1ps\"; capacitive_load_unit (1,ff); voltage_unit : \"1V\"; current_unit : \"1mA\"; leakage_power_unit : \"1nW\"; pulling_resistance_unit : \"1kohm\"; slew_lower_threshold_pct_rise : 10; slew_upper_threshold_pct_rise : 90; slew_lower_threshold_pct_fall : 10; slew_upper_threshold_pct_fall : 90; slew_derate_from_library : 1;";

/// An inverter `name` in a LEF whose input pin is called `lef_in`.
fn lef_macro(name: &str, lef_in: &str) -> String {
    format!(
        "MACRO {name}\n CLASS CORE ;\n SIZE 1 BY 1 ;\n SITE unit ;\n PIN {lef_in}\n DIRECTION INPUT ;\n USE SIGNAL ;\n END {lef_in}\n PIN Y\n DIRECTION OUTPUT ;\n USE SIGNAL ;\n END Y\nEND {name}\n"
    )
}

/// A Liberty file of inverters with input pin `A`.
fn lib(lib_name: &str, cells: &[&str]) -> String {
    let tab = "values (\"5, 6\", \"7, 8\")";
    let mut s = format!(
        "library ({lib_name}) {{ delay_model : table_lookup; {UNITS}\n\
         lu_table_template (t) {{ variable_1 : input_net_transition; variable_2 : total_output_net_capacitance; index_1 (\"1, 2\"); index_2 (\"1, 2\"); }}\n"
    );
    for c in cells {
        writeln!(
            s,
            "cell ({c}) {{ cell_footprint : \"inv\"; cell_leakage_power : 3; \
             pin (A) {{ direction : input; capacitance : 2; }} \
             pin (Y) {{ direction : output; function : \"!A\"; timing () {{ related_pin : \"A\"; timing_sense : negative_unate; \
             cell_rise (t) {{ {tab}; }} cell_fall (t) {{ {tab}; }} rise_transition (t) {{ {tab}; }} fall_transition (t) {{ {tab}; }} }} }} }}"
        )
        .unwrap();
    }
    s.push_str("}\n");
    s
}

fn file(path: &str, text: &str) -> SourceFile {
    SourceFile {
        path: path.into(),
        bytes: text.as_bytes().to_vec(),
    }
}

#[test]
fn a_cell_with_other_pin_names_in_the_lef_is_left_out_with_one_warning() {
    // `a1` is good; `a2` has `IN` in its LEF; `b1` is good, `b2` has `IN`.
    let lef = format!(
        "{}{}{}{}",
        lef_macro("a1", "A"),
        lef_macro("a2", "IN"),
        lef_macro("b1", "A"),
        lef_macro("b2", "IN")
    );
    let inputs = LibInputs {
        liberty: file("a.lib", &lib("a", &["a1", "a2"])),
        tech_lef: file("t.tlef", TECH),
        cell_lefs: vec![file("c.lef", &lef)],
    };
    let b = build_multi_vt(
        &inputs,
        &[file("b.lib", &lib("b", &["b1", "b2"]))],
        &FitKnobs::default(),
        &TechRc::default(),
        &["R".to_owned(), "L".to_owned()],
        "test",
    )
    .unwrap_or_else(|d| panic!("{d:#?}"));
    let names: Vec<&str> = b.library.masters.iter().map(|m| m.name.as_str()).collect();
    assert_eq!(names, ["a1", "b1"]);
    b.library.validate().unwrap();
    // One warning for each cell, with the pins; the old pin and function codes stay out.
    let w: Vec<_> = b
        .diags
        .iter()
        .filter(|d| d.code().as_str() == "LB0174")
        .collect();
    assert_eq!(w.len(), 2, "{:#?}", b.diags);
    assert!(w.iter().all(|d| d.severity() == Severity::Warning));
    assert_eq!(
        w[0].message,
        "cell `a2` is left out: its pins differ between a.lib and c.lef; \
         only in Liberty: `A`; only in LEF: `IN`"
    );
    assert!(
        w[1].message.starts_with("cell `b2` is left out: "),
        "{}",
        w[1].message
    );
    assert!(
        b.diags
            .iter()
            .all(|d| !matches!(d.code().as_str(), "LB0003" | "LB0012" | "LB0022" | "LB0025")),
        "{:#?}",
        b.diags
    );
    assert_eq!(
        b.diags
            .iter()
            .filter(|d| d.severity() == Severity::Error)
            .count(),
        0
    );
    // No leftover: the Vt classes, the footprint and the families.
    let vt = |n: &str| {
        b.library
            .masters
            .iter()
            .find(|m| m.name == n)
            .unwrap()
            .vt_class
            .clone()
    };
    assert_eq!(
        (vt("a1").as_deref(), vt("b1").as_deref()),
        (Some("R"), Some("L"))
    );
    let members: Vec<usize> = b
        .library
        .footprints
        .iter()
        .flat_map(|f| f.members.iter().map(|m| m.index()))
        .chain(
            b.library
                .families
                .iter()
                .flat_map(|f| f.members.iter().map(|m| m.index())),
        )
        .collect();
    assert!(members.iter().all(|&i| i < 2), "{members:?}");
}

#[test]
fn a_cell_in_two_liberty_files_still_fails_with_the_duplicate_error() {
    // `a` is in both files and its LEF pin is called `IN`: not left out, so `LB0005` stays.
    let inputs = LibInputs {
        liberty: file("a.lib", &lib("a", &["a"])),
        tech_lef: file("t.tlef", TECH),
        cell_lefs: vec![file("c.lef", &lef_macro("a", "IN"))],
    };
    let e = build_multi_vt(
        &inputs,
        &[file("b.lib", &lib("b", &["a"]))],
        &FitKnobs::default(),
        &TechRc::default(),
        &[],
        "test",
    )
    .unwrap_err();
    assert!(e.iter().any(|d| d.code().as_str() == "LB0005"), "{e:#?}");
    assert!(e.iter().all(|d| d.code().as_str() != "LB0174"), "{e:#?}");
}
