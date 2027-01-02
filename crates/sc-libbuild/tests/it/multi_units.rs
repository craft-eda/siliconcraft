//! A build from Liberty files with other units and other thresholds: each file is converted
//! to ps, fF and nW with its own unit attributes, and its cells keep its own thresholds.
#![allow(clippy::unwrap_used, reason = "test code")]

use craft_db::library::{Master, PinThresholds};
use sc_libbuild::{FitKnobs, LibInputs, SourceFile, build_multi};

const TECH: &str = "VERSION 5.8 ;\nBUSBITCHARS \"[]\" ;\nDIVIDERCHAR \"/\" ;\nUNITS\n DATABASE MICRONS 1000 ;\nEND UNITS\nMANUFACTURINGGRID 0.005 ;\nLAYER m1\n TYPE ROUTING ;\n DIRECTION HORIZONTAL ;\n PITCH 0.2 ;\n WIDTH 0.1 ;\nEND m1\nSITE unit\n CLASS CORE ;\n SIZE 0.2 BY 1 ;\nEND unit\nEND LIBRARY\n";

const PS: &str = "time_unit : \"1ps\"; capacitive_load_unit (1,ff); voltage_unit : \"1V\"; current_unit : \"1mA\"; leakage_power_unit : \"1nW\"; pulling_resistance_unit : \"1kohm\";";
const NS: &str = "time_unit : \"1ns\"; capacitive_load_unit (1,pf); voltage_unit : \"1V\"; current_unit : \"1uA\"; leakage_power_unit : \"1uW\"; pulling_resistance_unit : \"1kohm\";";
const T_A: &str = "slew_lower_threshold_pct_rise : 10; slew_upper_threshold_pct_rise : 90; slew_lower_threshold_pct_fall : 10; slew_upper_threshold_pct_fall : 90; slew_derate_from_library : 1;";
const T_B: &str = "slew_lower_threshold_pct_rise : 20; slew_upper_threshold_pct_rise : 80; slew_lower_threshold_pct_fall : 20; slew_upper_threshold_pct_fall : 80; input_threshold_pct_rise : 40; output_threshold_pct_fall : 60; slew_derate_from_library : 0.5;";

fn lef_macro(name: &str) -> String {
    format!(
        "MACRO {name}\n CLASS CORE ;\n SIZE 1 BY 1 ;\n SITE unit ;\n PIN A\n DIRECTION INPUT ;\n USE SIGNAL ;\n END A\n PIN Y\n DIRECTION OUTPUT ;\n USE SIGNAL ;\n END Y\nEND {name}\n"
    )
}

/// One library with one inverter `name`. The times, loads, pin capacitance and leakage are
/// 5 to 8 ps, 1 and 2 fF, 2 fF and 3 nW, written in the units of the file: `tk` is one ps in
/// its time unit, `ck` one fF in its capacitance unit and `lk` one nW in its power unit.
fn lib(name: &str, units: &str, thresholds: &str, (tk, ck, lk): (f64, f64, f64)) -> String {
    let t = |x: f64| format!("{}", x * tk);
    let c = |x: f64| format!("{}", x * ck);
    let tab = format!(
        "values (\"{}, {}\", \"{}, {}\")",
        t(5.0),
        t(6.0),
        t(7.0),
        t(8.0)
    );
    format!(
        "library ({name}) {{ delay_model : table_lookup; {units} {thresholds}\n\
         lu_table_template (t) {{ variable_1 : input_net_transition; variable_2 : total_output_net_capacitance; index_1 (\"{}, {}\"); index_2 (\"{}, {}\"); }}\n\
         cell ({name}) {{ cell_leakage_power : {}; \
         pin (A) {{ direction : input; capacitance : {}; }} \
         pin (Y) {{ direction : output; function : \"!A\"; timing () {{ related_pin : \"A\"; timing_sense : negative_unate; \
         cell_rise (t) {{ {tab}; }} cell_fall (t) {{ {tab}; }} rise_transition (t) {{ {tab}; }} fall_transition (t) {{ {tab}; }} }} }} }} }}\n",
        t(1.0),
        t(2.0),
        c(1.0),
        c(2.0),
        3.0 * lk,
        c(2.0),
    )
}

fn file(path: &str, text: &str) -> SourceFile {
    SourceFile {
        path: path.into(),
        bytes: text.as_bytes().to_vec(),
    }
}

fn master<'a>(m: &'a [Master], name: &str) -> &'a Master {
    m.iter().find(|m| m.name == name).unwrap()
}

fn build(first: &str, second: &str) -> sc_libbuild::Built {
    let lef = format!("{}{}", lef_macro("a"), lef_macro("b"));
    let inputs = LibInputs {
        liberty: file("a.lib", first),
        tech_lef: file("t.tlef", TECH),
        cell_lefs: vec![file("c.lef", &lef)],
    };
    build_multi(
        &inputs,
        &[file("b.lib", second)],
        &FitKnobs::default(),
        "test",
    )
    .unwrap_or_else(|d| panic!("{d:#?}"))
}

fn rise_table(m: &Master) -> (Vec<f64>, Vec<f64>, Vec<f64>) {
    let t = m.arcs[0].tables.cell_rise.as_ref().unwrap();
    (t.index_1.clone(), t.index_2.clone(), t.values.clone())
}

fn close(a: &[f64], b: &[f64]) {
    assert_eq!(a.len(), b.len(), "{a:?} {b:?}");
    for (x, y) in a.iter().zip(b) {
        assert!((x - y).abs() < 1e-9, "{a:?} {b:?}");
    }
}

#[test]
fn a_file_with_other_units_is_converted_to_ps_ff_and_nw() {
    let first = lib("a", PS, T_A, (1.0, 1.0, 1.0));
    // 1 ps is 0.001 ns, 1 fF is 0.001 pf, 1 nW is 0.001 uW.
    let second = lib("b", NS, T_A, (0.001, 0.001, 0.001));
    let b = build(&first, &second);
    let (a, bm) = (
        master(&b.library.masters, "a"),
        master(&b.library.masters, "b"),
    );
    let cap = |m: &Master| m.pins.iter().find(|p| p.name == "A").unwrap().cap_ff;
    assert_eq!(cap(a), 2.0);
    assert!((cap(bm) - 2.0).abs() < 1e-9, "{}", cap(bm));
    let (ta, tb) = (rise_table(a), rise_table(bm));
    assert_eq!(ta.2, [5.0, 6.0, 7.0, 8.0]);
    close(&ta.0, &tb.0);
    close(&ta.1, &tb.1);
    close(&ta.2, &tb.2);
    close(&[a.leakage_nw.unwrap()], &[bm.leakage_nw.unwrap()]);
    let notes: Vec<_> = b
        .diags
        .iter()
        .filter(|d| d.code().as_str() == "LB0157")
        .collect();
    let [n] = &notes[..] else {
        panic!("{:?}", b.diags)
    };
    assert_eq!(n.severity(), craft_api::diag::Severity::Note);
    assert!(
        n.message
            .starts_with("b.lib: converted to the units and thresholds of a.lib: ")
            && n.message
                .contains("time unit 1000 ps and capacitance unit 1000 fF to 1 ps and 1 fF"),
        "{}",
        n.message
    );
    assert!(!n.message.contains("kept on its cells"), "{}", n.message);
}

#[test]
fn a_file_with_other_thresholds_keeps_them_on_its_pins() {
    let b = build(
        &lib("a", PS, T_A, (1.0, 1.0, 1.0)),
        &lib("b", PS, T_B, (1.0, 1.0, 1.0)),
    );
    let (a, bm) = (
        master(&b.library.masters, "a"),
        master(&b.library.masters, "b"),
    );
    let notes: Vec<_> = b
        .diags
        .iter()
        .filter(|d| d.code().as_str() == "LB0157")
        .collect();
    let [n] = &notes[..] else {
        panic!("{:?}", b.diags)
    };
    for want in [
        "slew_lower_threshold_pct_rise 20 kept on its cells, first file 10",
        "slew_upper_threshold_pct_fall 80 kept on its cells, first file 90",
        "input_threshold_pct_rise 40 kept on its cells, first file 50",
        "output_threshold_pct_fall 60 kept on its cells, first file 50",
        "slew_derate_from_library 0.5 kept on its cells, first file 1",
    ] {
        assert!(n.message.contains(want), "{want}: {}", n.message);
    }
    assert!(!n.message.contains("time unit"), "{}", n.message);
    // The cells of the first file need no override: one threshold set costs nothing.
    for p in &a.pins {
        assert_eq!(p.thresholds, PinThresholds::default(), "{}", p.name);
    }
    for p in &bm.pins {
        let t = p.thresholds;
        assert_eq!(t.slew_lower_rise_pct, Some(20.0), "{}", p.name);
        assert_eq!(t.slew_upper_rise_pct, Some(80.0));
        assert_eq!(t.slew_lower_fall_pct, Some(20.0));
        assert_eq!(t.slew_upper_fall_pct, Some(80.0));
        assert_eq!(t.input_rise_pct, Some(40.0));
        assert_eq!(t.output_fall_pct, Some(60.0));
        assert_eq!(t.slew_derate, Some(0.5));
        // 50 percent is the published default in both files: no override.
        assert_eq!(t.input_fall_pct, None);
        assert_eq!(t.output_rise_pct, None);
    }
}

const WLM: &str =
    "wire_load (small) { capacitance : 0.1; resistance : 2; slope : 3; fanout_length (1, 4); }";

/// [`build`] with the wire-load text `a` in the first file and `b` in the second. The first
/// file is in ps and fF, the second in ns and pF.
fn try_wire_loads(
    a: &str,
    b: &str,
) -> Result<sc_libbuild::Built, Vec<craft_api::diag::Diagnostic>> {
    let lef = format!("{}{}", lef_macro("a"), lef_macro("b"));
    let inputs = LibInputs {
        liberty: file(
            "a.lib",
            &lib("a", &format!("{PS} {a}"), T_A, (1.0, 1.0, 1.0)),
        ),
        tech_lef: file("t.tlef", TECH),
        cell_lefs: vec![file("c.lef", &lef)],
    };
    let second = lib("b", &format!("{NS} {b}"), T_A, (1e-3, 1e-3, 1e-3));
    build_multi(
        &inputs,
        &[file("b.lib", &second)],
        &FitKnobs::default(),
        "test",
    )
}

fn messages(d: &[craft_api::diag::Diagnostic], code: &str) -> Vec<String> {
    d.iter()
        .filter(|d| d.code().as_str() == code)
        .map(|d| d.message.clone())
        .collect()
}

#[test]
fn the_wire_load_models_of_every_file_are_in_the_library() {
    // `small` is the same model in both files: 0.0001 pF is 0.1 fF.
    let b = try_wire_loads(
        &format!("{WLM} default_wire_load : \"small\";"),
        "wire_load (small) { capacitance : 0.0001; resistance : 2; slope : 3; fanout_length (1, 4); }\n\
         wire_load (big) { capacitance : 0.0002; resistance : 5; }\n\
         wire_load_selection (s) { wire_load_from_area (0, 10, big); }\n\
         default_wire_load : \"big\"; default_wire_load_mode : top;",
    )
    .unwrap_or_else(|d| panic!("{d:#?}"));
    let w = &b.library.wire_loads;
    let names: Vec<_> = w.models.iter().map(|m| m.name.as_str()).collect();
    assert_eq!(names, ["small", "big"]);
    assert_eq!(w.models[1].capacitance_ff, Some(0.2));
    assert_eq!(w.models[1].resistance, Some(5.0));
    assert_eq!(w.selections[0].ranges[0].model, "big");
    assert_eq!(w.default.as_deref(), Some("small"));
    assert_eq!(w.default_mode.as_deref(), Some("top"));
    assert_eq!(
        messages(&b.diags, "LB0168"),
        ["b.lib: default_wire_load is `big`; `small` of a.lib is kept"]
    );
}

#[test]
fn a_first_file_without_wire_loads_takes_those_of_the_second() {
    let b = try_wire_loads("", &format!("{WLM} default_wire_load : \"small\";"))
        .unwrap_or_else(|d| panic!("{d:#?}"));
    let w = &b.library.wire_loads;
    assert_eq!(w.default_model().unwrap().name, "small");
    assert_eq!(w.resistance_unit_ohm, Some(1000.0));
    assert!(messages(&b.diags, "LB0168").is_empty(), "{:?}", b.diags);
}

#[test]
fn a_wire_load_group_with_other_values_in_two_files_is_lb0167() {
    // The text is the same, but 0.1 pF of the second file is 100 fF.
    let d = try_wire_loads(WLM, WLM).unwrap_err();
    assert_eq!(
        messages(&d, "LB0167"),
        ["b.lib: wire_load `small` has other values than in a.lib"]
    );
    let sel = |m: &str| format!("wire_load_selection (s) {{ wire_load_from_area (0, 10, {m}); }}");
    let d = try_wire_loads(&sel("x"), &sel("y")).unwrap_err();
    assert_eq!(
        messages(&d, "LB0167"),
        ["b.lib: wire_load_selection `s` has other values than in a.lib"]
    );
}

#[test]
fn the_resistance_of_a_further_file_is_in_the_unit_of_the_first() {
    let of_units = |unit_a: &str, unit_b: &str| {
        let lef = format!("{}{}", lef_macro("a"), lef_macro("b"));
        let kohm = "pulling_resistance_unit : \"1kohm\";";
        let text = |name: &str, unit: &str| {
            let units = PS.replace(kohm, unit);
            let model = format!("{units} wire_load (w{name}) {{ resistance : 2; }}");
            lib(name, &model, T_A, (1.0, 1.0, 1.0))
        };
        let inputs = LibInputs {
            liberty: file("a.lib", &text("a", unit_a)),
            tech_lef: file("t.tlef", TECH),
            cell_lefs: vec![file("c.lef", &lef)],
        };
        build_multi(
            &inputs,
            &[file("b.lib", &text("b", unit_b))],
            &FitKnobs::default(),
            "test",
        )
        .unwrap_or_else(|d| panic!("{d:#?}"))
    };
    let (one, kilo) = (
        "pulling_resistance_unit : \"1ohm\";",
        "pulling_resistance_unit : \"1kohm\";",
    );
    for (a, b, unit, want) in [
        (one, kilo, 1.0, 2000.0),
        (kilo, one, 1000.0, 0.002),
        (kilo, kilo, 1000.0, 2.0),
    ] {
        let two = of_units(a, b);
        let w = &two.library.wire_loads;
        assert_eq!(w.resistance_unit_ohm, Some(unit));
        assert_eq!(w.models[0].resistance, Some(2.0));
        assert_eq!(w.models[1].resistance, Some(want));
        assert!(messages(&two.diags, "LB0169").is_empty(), "{:?}", two.diags);
    }
    let two = of_units(kilo, "");
    assert_eq!(two.library.wire_loads.models[1].resistance, None);
    assert_eq!(
        messages(&two.diags, "LB0169"),
        [
            "b.lib: the resistance of wire_load `wb` is left out: `pulling_resistance_unit` is known for only one of this file and the files before it"
        ]
    );
}
