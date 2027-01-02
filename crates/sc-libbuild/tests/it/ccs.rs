//! The CCS source of the driver waveform: output current vectors integrated to the time at
//! fixed fractions of the swing, and the reason an arc has none.
#![allow(
    clippy::unwrap_used,
    clippy::float_cmp,
    reason = "test code; the values compared are exact by construction"
)]

use craft_db::library::{DriverWaves, Library, Nldm, WaveAbsent, WaveSource};
use sc_libbuild::{FitKnobs, LibInputs, SourceFile, build_with};

const TECH: &str = "VERSION 5.8 ;\nBUSBITCHARS \"[]\" ;\nDIVIDERCHAR \"/\" ;\nUNITS\n DATABASE MICRONS 1000 ;\nEND UNITS\nMANUFACTURINGGRID 0.005 ;\nLAYER m1\n TYPE ROUTING ;\n DIRECTION HORIZONTAL ;\n PITCH 0.2 ;\n WIDTH 0.1 ;\nEND m1\nSITE unit\n CLASS CORE ;\n SIZE 0.2 BY 1 ;\nEND unit\nEND LIBRARY\n";

const HEADER: &str = "time_unit : \"1ps\"; capacitive_load_unit (1,ff); voltage_unit : \"1V\"; current_unit : \"1mA\"; nom_voltage : 1.0; slew_lower_threshold_pct_rise : 10; slew_upper_threshold_pct_rise : 90; slew_lower_threshold_pct_fall : 10; slew_upper_threshold_pct_fall : 90; input_threshold_pct_rise : 50; input_threshold_pct_fall : 50; output_threshold_pct_rise : 50; output_threshold_pct_fall : 50;";

fn lef_macro(name: &str) -> String {
    format!(
        "MACRO {name}\n CLASS CORE ;\n SIZE 1 BY 1 ;\n SITE unit ;\n PIN A\n DIRECTION INPUT ;\n USE SIGNAL ;\n END A\n PIN Y\n DIRECTION OUTPUT ;\n USE SIGNAL ;\n END Y\nEND {name}\n"
    )
}

/// One vector of a constant current `i` mA (negative for a falling output) into the load `c`
/// fF, sampled 8 times from `t0` ps until the charge made is `end` times the swing of 1 V.
fn vector(r: f64, slew: f64, c: f64, i: f64, t0: f64, end: f64) -> String {
    let total = end * c / i.abs();
    let steps = 8;
    let dt = total / f64::from(steps);
    let times: Vec<String> = (0..=steps)
        .map(|k| format!("{}", t0 + f64::from(k) * dt))
        .collect();
    let values: Vec<String> = (0..=steps).map(|_| format!("{i}")).collect();
    format!(
        "vector (ct) {{ reference_time : {r}; index_1 (\"{slew}\"); index_2 (\"{c}\"); index_3 (\"{}\"); values (\"{}\"); }}",
        times.join(", "),
        values.join(", ")
    )
}

/// The delay table of the test cells, and a transition table whose load slope is four times
/// that of the delay, which a fitted source can take (the ratio is above the limit of a current
/// source and below that of a resistor to the rail only for the thresholds of `HEADER`).
const DELAY: &str = "values (\"5, 6\", \"7, 8\")";
const SLEW: &str = "values (\"5, 9\", \"7, 11\")";

fn cell(name: &str, ccs: &str) -> String {
    cell_with(name, DELAY, SLEW, ccs)
}

fn cell_with(name: &str, delay: &str, slew: &str, ccs: &str) -> String {
    format!(
        "cell ({name}) {{ pin (A) {{ direction : input; capacitance : 2; }} \
         pin (Y) {{ direction : output; function : \"!A\"; timing () {{ related_pin : \"A\"; timing_sense : negative_unate; \
         cell_rise (t) {{ {delay}; }} rise_transition (t) {{ {slew}; }} {ccs} }} }} }}\n"
    )
}

/// A library with two equal cells `inv` and `inv2`, one arc `A -> Y` each, a 2 x 2 delay table
/// and `ccs` as the extra groups of the timing group.
fn lib_with(ccs: &str) -> String {
    format!(
        "library (t) {{ delay_model : table_lookup; {HEADER}\n\
         lu_table_template (t) {{ variable_1 : input_net_transition; variable_2 : total_output_net_capacitance; index_1 (\"10, 20\"); index_2 (\"1, 2\"); }}\n\
         output_current_template (ct) {{ variable_1 : input_net_transition; variable_2 : total_output_net_capacitance; variable_3 : time; }}\n\
         {}{} }}\n",
        cell("inv", ccs),
        cell("inv2", ccs),
    )
}

/// A library whose rising edge has the current group `rise` (`None`: no CCS at all).
fn lib(rise: Option<&str>) -> String {
    lib_with(&rise.map_or(String::new(), |g| {
        format!("output_current_rise () {{ {g} }}")
    }))
}

/// The four vectors of a good rising group; `end` is the charge made at the last sample.
fn good_group(end: f64) -> String {
    let mut g = String::new();
    for (s, r) in [(10.0, 5.0), (20.0, 7.0)] {
        for c in [1.0, 2.0] {
            g.push_str(&vector(r, s, c, 0.5, 30.0, end));
        }
    }
    g
}

fn inputs(text: String) -> LibInputs {
    LibInputs {
        liberty: SourceFile {
            path: "t.lib".into(),
            bytes: text.into_bytes(),
        },
        tech_lef: SourceFile {
            path: "t.tlef".into(),
            bytes: TECH.as_bytes().to_vec(),
        },
        cell_lefs: vec![SourceFile {
            path: "c.lef".into(),
            bytes: format!("{}{}", lef_macro("inv"), lef_macro("inv2")).into_bytes(),
        }],
    }
}

fn build(text: String) -> sc_libbuild::Built {
    build_with(&inputs(text), &FitKnobs::default(), "test").unwrap_or_else(|d| panic!("{d:#?}"))
}

fn tables(l: &Library) -> &Nldm {
    &l.masters[0].arcs[0].tables
}

fn why(l: &Library) -> Option<WaveAbsent> {
    tables(l).rise_wave_why
}

/// The rising edge has the fitted waveform: the time at the output threshold is the delay of the
/// table at every grid point, and the reference is 0.
fn assert_fitted(l: &Library) {
    let w = tables(l).rise_wave.as_ref().unwrap();
    assert_eq!(w.source, WaveSource::Fit);
    assert_eq!(w.reference, [0.0, 0.0]);
    assert_eq!(w.swing, 1.0);
    let k = w.levels.iter().position(|l| *l == 0.5).unwrap();
    let want = [5.0, 6.0, 7.0, 8.0];
    for (p, d) in want.iter().enumerate() {
        let t = w.time[p * w.levels.len() + k];
        assert!((t - d).abs() < 1e-9, "{p}: {t} against {d}");
    }
    // The levels end at the upper slew threshold.
    assert_eq!(w.levels.last(), Some(&0.9));
}

#[test]
fn a_constant_current_gives_a_linear_time_at_each_level() {
    let b = build(lib(Some(&good_group(1.2))));
    let t = tables(&b.library);
    let w: &DriverWaves = t.rise_wave.as_ref().expect("a CCS wave");
    assert_eq!(t.rise_wave_why, None);
    assert_eq!(w.source, WaveSource::Ccs);
    assert_eq!(w.slew, [10.0, 20.0]);
    assert_eq!(w.load, [1.0, 2.0]);
    assert_eq!(w.reference, [5.0, 7.0]);
    assert_eq!(w.swing, 1.0);
    // 10 %, 50 % and 90 % are the thresholds, 5 % to 95 % in steps of 10 %, and the inner
    // vertices of the waveform solve: the point halfway between the lower slew and the output
    // threshold (30 %) and the two thirds points between the output and the upper slew
    // threshold (63.3 % and 76.7 %).
    let want = [
        0.05,
        0.1,
        0.15,
        0.25,
        0.3,
        0.35,
        0.45,
        0.5,
        0.55,
        0.5 + 0.4 / 3.0,
        0.65,
        0.75,
        0.5 + 0.8 / 3.0,
        0.85,
        0.9,
        0.95,
    ];
    assert_eq!(w.levels.len(), want.len());
    for (a, b) in w.levels.iter().zip(want) {
        assert!((a - b).abs() < 1e-12, "{:?}", w.levels);
    }
    let n = w.levels.len();
    for si in 0..2 {
        for (ci, c) in [1.0, 2.0].into_iter().enumerate() {
            for (k, level) in w.levels.iter().enumerate() {
                let at = (si * 2 + ci) * n + k;
                // t = t0 + level * C * V / I, and the current is the constant 0.5 mA.
                let expect = 30.0 + level * c / 0.5;
                assert!(
                    (w.time[at] - expect).abs() < 1e-9,
                    "{} {expect}",
                    w.time[at]
                );
                assert_eq!(w.current[at], 0.5);
            }
        }
    }
}

#[test]
fn a_vector_that_stops_at_90_percent_has_no_wave_and_the_rail_reason() {
    // One load of one slew stops at 90 % of the swing: the whole arc and edge has no CCS wave.
    let mut g = String::new();
    for (s, r) in [(10.0, 5.0), (20.0, 7.0)] {
        for c in [1.0, 2.0] {
            let end = if s == 20.0 && c == 2.0 { 0.9 } else { 1.2 };
            g.push_str(&vector(r, s, c, 0.5, 30.0, end));
        }
    }
    let b = build(lib(Some(&g)));
    assert_fitted(&b.library);
    assert_eq!(why(&b.library), Some(WaveAbsent::CcsRail));
}

#[test]
fn a_vector_that_just_reaches_the_rail_is_kept() {
    let b = build(lib(Some(&good_group(0.95))));
    assert!(tables(&b.library).rise_wave.is_some());
    assert_eq!(why(&b.library), None);
}

#[test]
fn reference_times_that_differ_across_loads_are_ccs_reference() {
    let mut g = String::new();
    for (s, r) in [(10.0, 5.0), (20.0, 7.0)] {
        for (c, dr) in [(1.0, 0.0), (2.0, 0.5)] {
            g.push_str(&vector(r + dr, s, c, 0.5, 30.0, 1.2));
        }
    }
    let b = build(lib(Some(&g)));
    assert_fitted(&b.library);
    assert_eq!(why(&b.library), Some(WaveAbsent::CcsReference));
}

#[test]
fn a_negative_reference_time_is_ccs_reference() {
    let mut g = String::new();
    for (s, r) in [(10.0, -1.0), (20.0, 7.0)] {
        for c in [1.0, 2.0] {
            g.push_str(&vector(r, s, c, 0.5, 30.0, 1.2));
        }
    }
    let b = build(lib(Some(&g)));
    assert_eq!(why(&b.library), Some(WaveAbsent::CcsReference));
}

#[test]
fn vectors_on_other_axes_than_the_delay_table_are_ccs_axes() {
    let mut g = String::new();
    for (s, r) in [(10.0, 5.0), (20.0, 7.0)] {
        // The loads 1 and 3 fF, but the delay table has 1 and 2 fF.
        for c in [1.0, 3.0] {
            g.push_str(&vector(r, s, c, 0.5, 30.0, 1.2));
        }
    }
    let b = build(lib(Some(&g)));
    assert_fitted(&b.library);
    assert_eq!(why(&b.library), Some(WaveAbsent::CcsAxes));
}

#[test]
fn a_missing_vector_is_ccs_axes() {
    let mut g = good_group(1.2);
    let cut = g.rfind("vector").unwrap();
    g.truncate(cut);
    let b = build(lib(Some(&g)));
    assert_eq!(why(&b.library), Some(WaveAbsent::CcsAxes));
}

#[test]
fn an_edge_with_a_table_and_no_ccs_group_is_no_ccs() {
    let b = build(lib(None));
    assert_fitted(&b.library);
    assert_eq!(why(&b.library), Some(WaveAbsent::NoCcs));
    // The falling edge has no delay table, so it has no reason either.
    assert_eq!(tables(&b.library).fall_wave_why, None);
}

#[test]
fn a_falling_output_has_negative_current_and_the_levels_of_the_fall() {
    let mut g = String::new();
    for (s, r) in [(10.0, 5.0), (20.0, 7.0)] {
        for c in [1.0, 2.0] {
            g.push_str(&vector(r, s, c, -0.5, 30.0, 1.2));
        }
    }
    let extra = format!(
        "cell_fall (t) {{ {DELAY}; }} fall_transition (t) {{ {SLEW}; }} output_current_fall () {{ {g} }}"
    );
    let b = build(lib_with(&extra));
    let w = tables(&b.library).fall_wave.as_ref().expect("a fall wave");
    assert!(w.current.iter().all(|i| *i == -0.5), "{:?}", w.current);
    // The levels of the fall are the same fractions of the swing made, in increasing order,
    // with the inner vertices between the thresholds of the fall.
    assert_eq!(w.levels.len(), 16, "{:?}", w.levels);
    assert!(w.levels.windows(2).all(|p| p[0] < p[1]), "{:?}", w.levels);
    for x in [0.3, 0.5 + 0.4 / 3.0, 0.5 + 0.8 / 3.0] {
        assert!(w.levels.iter().any(|l| (l - x).abs() < 1e-12), "{x}");
    }
    assert!(
        (w.time[0] - (30.0 + 0.05 / 0.5)).abs() < 1e-9,
        "{}",
        w.time[0]
    );
    // The rising edge of the same arc has a table and no group.
    assert_eq!(why(&b.library), Some(WaveAbsent::NoCcs));
}

#[test]
fn vectors_without_a_nominal_voltage_are_an_error() {
    let text = lib(Some(&good_group(1.2))).replace("nom_voltage : 1.0;", "");
    let e = build_with(&inputs(text), &FitKnobs::default(), "test").expect_err("an error");
    let d = e
        .iter()
        .find(|d| d.code().as_str() == "LB0162")
        .expect("LB0162");
    assert!(d.message.contains("nom_voltage"), "{}", d.message);
}

#[test]
fn vectors_without_a_current_unit_are_an_error() {
    let text = lib(Some(&good_group(1.2))).replace("current_unit : \"1mA\";", "");
    let e = build_with(&inputs(text), &FitKnobs::default(), "test").expect_err("an error");
    let d = e
        .iter()
        .find(|d| d.code().as_str() == "LB0161")
        .expect("LB0161");
    assert!(d.message.contains("current_unit"), "{}", d.message);
}

#[test]
fn equal_arcs_with_equal_waves_share_one_record() {
    let b = build(lib(Some(&good_group(1.2))));
    let m = &b.library.masters;
    assert!(m[0].arcs[0].tables.rise_wave.is_some());
    assert!(std::sync::Arc::ptr_eq(
        &m[0].arcs[0].tables,
        &m[1].arcs[0].tables
    ));
}

#[test]
fn an_edge_that_the_fit_cannot_solve_has_no_wave_and_names_the_grid_point() {
    // The delay falls with the load in the first row: the point (0, 0) has no slope.
    let delay = "values (\"5, 4\", \"7, 8\")";
    let text = lib_with("").replace(&cell("inv", ""), &cell_with("inv", delay, SLEW, ""));
    let b = build(text);
    assert!(tables(&b.library).rise_wave.is_none());
    assert_eq!(
        why(&b.library),
        Some(WaveAbsent::FitNoSolution { slew: 0, load: 0 })
    );
    // The second cell keeps its fit.
    let n = &b.library.masters[1].arcs[0].tables;
    assert_eq!(n.rise_wave.as_ref().unwrap().source, WaveSource::Fit);
    assert_eq!(n.rise_wave_why, Some(WaveAbsent::NoCcs));
}

#[test]
fn a_library_with_ccs_keeps_it_and_has_no_fit() {
    let b = build(lib(Some(&good_group(1.2))));
    let w = tables(&b.library).rise_wave.as_ref().unwrap();
    assert_eq!(w.source, WaveSource::Ccs);
    assert_eq!(why(&b.library), None);
}

#[test]
fn no_nominal_voltage_leaves_the_edge_without_a_fit_and_says_so_once() {
    let text = lib(None).replace("nom_voltage : 1.0;", "");
    let b = build(text);
    assert!(tables(&b.library).rise_wave.is_none());
    assert_eq!(why(&b.library), Some(WaveAbsent::NoCcs));
    let notes: Vec<_> = b
        .diags
        .iter()
        .filter(|d| d.code().as_str() == "LB0163")
        .collect();
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert!(
        notes[0].message.contains("nom_voltage"),
        "{}",
        notes[0].message
    );
    assert_eq!(notes[0].severity(), craft_api::diag::Severity::Note);
}
