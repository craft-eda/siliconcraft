//! The CCS groups of Liberty are read, not dropped: the timing groups (the driver model
//! `output_current_*` with its `vector` groups, the receiver model `receiver_capacitance*` and
//! the compact model `compact_ccs_*`, `base_curves`, `compact_lut_template`), the noise groups
//! (`ccsn_first_stage` and `ccsn_last_stage`) and the power groups (`dynamic_current`,
//! `intrinsic_parasitic`, `leakage_current`). Reference Manual R-2020.09, User Guide Volume 1 and
//! the three CCS guides, pages in the inventory. No kit has CCS data, so the libraries here are
//! written by hand.
#![allow(clippy::unwrap_used, reason = "test code")]

use sc_api::diag::Diagnostic;
use sc_format::coverage::{Support, parse_inventory};
use sc_liberty::{self as liberty, CcsnStage, IndexList, Library, Pin, Timing};

fn read(src: &str) -> (Library, Vec<Diagnostic>) {
    liberty::read(src.as_bytes(), "t.lib").unwrap()
}

fn read_err(src: &str) -> Vec<Diagnostic> {
    liberty::read(src.as_bytes(), "t.lib").unwrap_err()
}

/// A library with the given text at library level.
fn in_lib(body: &str) -> String {
    format!("library (l) {{ delay_model : table_lookup; {body} }}")
}

/// A library with the given text inside the timing group of an output pin.
fn in_timing(body: &str) -> String {
    in_lib(&format!(
        "cell (c) {{ pin (z) {{ direction : output; timing () {{ related_pin : \"a\"; {body} }} }} }}"
    ))
}

fn timing(lib: &Library) -> &Timing {
    &lib.cells[0].pins[0].timing[0]
}

fn nums(v: &[sc_text::num::Num]) -> Vec<f64> {
    v.iter().map(|n| n.value).collect()
}

fn error_message(errors: &[Diagnostic], code: &str) -> String {
    errors
        .iter()
        .find(|d| d.code().as_str() == code)
        .unwrap_or_else(|| panic!("no {code} in {errors:?}"))
        .message
        .clone()
}

#[test]
fn output_current_vectors_are_read() {
    let src = in_lib(
        "output_current_template (cct) { variable_1 : input_net_transition; \
           variable_2 : total_output_net_capacitance; variable_3 : time; \
           index_1 (\"0.1, 0.2\"); index_2 (\"1, 2\"); index_3 (\"1, 2, 3\"); } \
         cell (c) { pin (z) { direction : output; timing () { related_pin : \"a\"; \
           output_current_rise () { \
             vector (cct) { reference_time : 0.05; index_1 (0.1); index_2 (2.5); \
               index_3 (\"1.0, 1.5, 2.0\"); values (\"0.1, 0.4, 0.2\"); } \
             vector (cct) { reference_time : 0.07; index_1 (0.2); index_2 (2.5); \
               index_3 (\"1.0, 1.5, 2.0\"); values (\"0.2, 0.5, 0.3\"); } } \
           output_current_fall () { \
             vector (cct) { reference_time : 0.06; index_1 (0.1); index_2 (2.5); \
               index_3 (\"1.0, 2.0\"); values (\"-0.1, -0.2\"); } } } } }",
    );
    let (lib, diags) = read(&src);
    assert!(diags.is_empty(), "{diags:?}");
    let t = &lib.output_current_templates[0];
    assert_eq!(t.name, "cct");
    assert_eq!(
        t.variables,
        [
            "input_net_transition",
            "total_output_net_capacitance",
            "time"
        ]
    );
    assert_eq!(t.index.iter().map(Vec::len).collect::<Vec<_>>(), [2, 2, 3]);
    let rise = timing(&lib).output_current_rise.as_ref().unwrap();
    assert_eq!(rise.vectors.len(), 2);
    let v = &rise.vectors[1];
    assert_eq!(v.template.as_deref(), Some("cct"));
    assert_eq!(v.reference_time.as_ref().unwrap().value.value, 0.07);
    assert_eq!(nums(v.index_1.as_ref().unwrap()), [0.2]);
    assert_eq!(nums(v.index_2.as_ref().unwrap()), [2.5]);
    assert_eq!(nums(v.index_3.as_ref().unwrap()), [1.0, 1.5, 2.0]);
    assert_eq!(nums(&v.values), [0.2, 0.5, 0.3]);
    // The span of the vector is its group in the file.
    let text = &src[v.span.start as usize..v.span.end as usize];
    assert!(
        text.starts_with("vector (cct)") && text.contains("0.5") && text.ends_with('}'),
        "{text}"
    );
    let fall = timing(&lib).output_current_fall.as_ref().unwrap();
    assert_eq!(fall.vectors.len(), 1);
    assert_eq!(nums(&fall.vectors[0].values), [-0.1, -0.2]);
    assert_eq!(
        fall.vectors[0].reference_time.as_ref().unwrap().value.value,
        0.06
    );
}

#[test]
fn a_vector_without_local_indices_is_not_shape_checked() {
    let (lib, diags) = read(&in_timing(
        "output_current_rise () { vector (cct) { reference_time : 1; values (\"1, 2\"); } }",
    ));
    assert!(diags.is_empty(), "{diags:?}");
    let v = &timing(&lib).output_current_rise.as_ref().unwrap().vectors[0];
    assert!(v.index_1.is_none() && v.index_3.is_none());
    assert_eq!(v.values.len(), 2);
}

#[test]
fn a_vector_whose_values_do_not_match_its_indices_is_lib0009() {
    let errors = read_err(&in_timing(
        "output_current_rise () { vector (cct) { reference_time : 1; index_1 (0.1); \
         index_2 (1); index_3 (\"1, 2, 3\"); values (\"1, 2\"); } }",
    ));
    assert_eq!(
        error_message(&errors, "LIB0009"),
        "table has 2 values but its indices need 3"
    );
}

#[test]
fn a_bad_ccs_driver_value_is_lib0007_naming_the_attribute() {
    let errors = read_err(&in_timing(
        "output_current_rise () { vector (cct) { reference_time : fast; } }",
    ));
    assert!(
        error_message(&errors, "LIB0007").contains("`reference_time`: `fast` is not a number"),
        "{errors:?}"
    );
    let errors = read_err(&in_timing(
        "output_current_rise () { vector (cct) { reference_time : 1; reference_time : 2; } }",
    ));
    assert!(
        error_message(&errors, "LIB0007").contains("`reference_time`: given twice in one group"),
        "{errors:?}"
    );
    let errors = read_err(&in_timing("output_current_rise () { vector (a, b) { } }"));
    assert!(
        error_message(&errors, "LIB0007").contains("`vector`: expected at most one argument"),
        "{errors:?}"
    );
    let errors = read_err(&in_timing(
        "output_current_rise () { } output_current_rise () { }",
    ));
    assert_eq!(
        error_message(&errors, "LIB0007"),
        "a `timing` group can have only one `output_current_rise` group"
    );
}

#[test]
fn receiver_capacitance_is_read_at_the_pin_and_at_the_timing_level() {
    let src = in_lib(
        "lu_table_template (rcv) { variable_1 : input_net_transition; index_1 (\"0.1, 0.2\"); } \
         cell (c) { \
           pin (a) { direction : input; \
             receiver_capacitance () { when : \"!b\"; char_when : \"b\"; \
               char_when_rise : \"b\"; char_when_fall : \"!b\"; mode (rw, read); \
               receiver_capacitance1_rise (rcv) { values (\"1.5, 2.5\"); } \
               receiver_capacitance1_fall (rcv) { values (\"1.6, 2.6\"); } \
               receiver_capacitance2_rise () { index_1 (\"0.1, 0.2\"); values (\"1.7, 2.7\"); } \
               receiver_capacitance2_fall (rcv) { values (\"1.8, 2.8\"); } } \
             receiver_capacitance () { when : \"b\"; \
               receiver_capacitance1_rise (rcv) { values (\"3, 4\"); } } } \
           pin (z) { direction : output; timing () { related_pin : \"a\"; \
             receiver_capacitance1_fall (rcv) { index_1 (\"0.1\"); index_2 (\"1\"); values (\"0.5\"); } \
             receiver_capacitance2_rise (rcv) { values (\"0.7\"); } \
             receiver_capacitance () { \
               receiver_capacitance2_fall (rcv) { values (\"0.9, 1.0\"); } } } } }",
    );
    let (lib, diags) = read(&src);
    assert!(diags.is_empty(), "{diags:?}");
    let pin: &Pin = &lib.cells[0].pins[0];
    assert_eq!(pin.receiver_capacitance.len(), 2);
    let r = &pin.receiver_capacitance[0];
    assert_eq!(r.when.as_ref().unwrap().value, "!b");
    assert_eq!(r.char_when.as_ref().unwrap().value, "b");
    assert_eq!(r.char_when_rise.as_ref().unwrap().value, "b");
    assert_eq!(r.char_when_fall.as_ref().unwrap().value, "!b");
    let (name, value) = r.mode.as_ref().unwrap();
    assert_eq!((name.value.as_str(), value.value.as_str()), ("rw", "read"));
    let rise1 = r.tables.rise1.as_ref().unwrap();
    assert_eq!(rise1.template.as_deref(), Some("rcv"));
    assert_eq!(nums(&rise1.values), [1.5, 2.5]);
    assert_eq!(nums(&r.tables.fall1.as_ref().unwrap().values), [1.6, 2.6]);
    let rise2 = r.tables.rise2.as_ref().unwrap();
    assert_eq!(rise2.template, None);
    assert_eq!(nums(rise2.index_1.as_ref().unwrap()), [0.1, 0.2]);
    assert_eq!(nums(&r.tables.fall2.as_ref().unwrap().values), [1.8, 2.8]);
    // The second group of the pin has its own state and only one table.
    let r2 = &pin.receiver_capacitance[1];
    assert_eq!(r2.when.as_ref().unwrap().value, "b");
    assert!(r2.tables.rise2.is_none() && r2.tables.fall1.is_none());
    // The timing level: tables in the group, and tables in a wrapper group.
    let t = &lib.cells[0].pins[1].timing[0];
    let fall1 = t.receiver_tables.fall1.as_ref().unwrap();
    assert_eq!(nums(&fall1.values), [0.5]);
    assert_eq!(nums(fall1.index_2.as_ref().unwrap()), [1.0]);
    assert_eq!(
        nums(&t.receiver_tables.rise2.as_ref().unwrap().values),
        [0.7]
    );
    assert!(t.receiver_tables.rise1.is_none());
    assert_eq!(t.receiver_capacitance.len(), 1);
    assert_eq!(
        nums(
            &t.receiver_capacitance[0]
                .tables
                .fall2
                .as_ref()
                .unwrap()
                .values
        ),
        [0.9, 1.0]
    );
}

#[test]
fn a_bus_takes_the_receiver_capacitance_of_a_pin() {
    let (lib, diags) = read(&in_lib(
        "cell (c) { bus (b) { bus_type : t; direction : input; \
           receiver_capacitance () { receiver_capacitance1_rise () { values (\"1\"); } } } }",
    ));
    assert!(
        diags.iter().all(|d| d.code().as_str() != "LIB0006"),
        "{diags:?}"
    );
    let b = &lib.cells[0].buses[0];
    assert_eq!(b.attrs.receiver_capacitance.len(), 1);
}

#[test]
fn a_receiver_table_whose_values_do_not_match_its_indices_is_lib0009() {
    let errors = read_err(&in_timing(
        "receiver_capacitance1_rise (t) { index_1 (\"0.1, 0.2\"); index_2 (\"1, 2\"); \
         values (\"1, 2, 3\"); }",
    ));
    assert_eq!(
        error_message(&errors, "LIB0009"),
        "table has 3 values but its indices need 4"
    );
}

#[test]
fn a_receiver_group_given_twice_is_lib0007() {
    let errors = read_err(&in_timing(
        "receiver_capacitance2_fall (t) { values (\"1\"); } \
         receiver_capacitance2_fall (t) { values (\"2\"); }",
    ));
    assert_eq!(
        error_message(&errors, "LIB0007"),
        "a `timing` group can have only one `receiver_capacitance2_fall` group"
    );
    let errors = read_err(&in_lib(
        "cell (c) { pin (a) { direction : input; receiver_capacitance () { \
         receiver_capacitance1_rise (t) { } receiver_capacitance1_rise (t) { } } } }",
    ));
    assert_eq!(
        error_message(&errors, "LIB0007"),
        "a `receiver_capacitance` group can have only one `receiver_capacitance1_rise` group"
    );
    let errors = read_err(&in_lib(
        "cell (c) { pin (a) { direction : input; receiver_capacitance () { when : \"a\"; \
         when : \"b\"; } } }",
    ));
    assert!(
        error_message(&errors, "LIB0007").contains("`when`: given twice in one group"),
        "{errors:?}"
    );
}

#[test]
fn compact_ccs_is_read() {
    let src = in_lib(
        "base_curves (ctbc1) { base_curve_type : ccs_timing_half_curve; \
           curve_x (\"0.2, 0.5, 0.8\"); curve_y (1, \"0.8, 0.5, 0.2\"); \
           curve_y (2, \"0.7, 0.4, 0.1\"); } \
         compact_lut_template (ltt3) { base_curves_group : ctbc1; \
           variable_1 : input_net_transition; variable_2 : total_output_net_capacitance; \
           variable_3 : curve_parameters; index_1 (\"0.1, 0.2\"); index_2 (\"1.0, 2.0\"); \
           index_3 (\"init_current, peak_current, peak_voltage, peak_time, left_id, right_id\"); } \
         cell (c) { pin (z) { direction : output; timing () { related_pin : \"a\"; \
           compact_ccs_rise (ltt3) { base_curves_group : \"ctbc1\"; \
             values (\"0.1, 0.5, 0.6, 0.8, 1, 2\", \"0.15, 0.55, 0.65, 0.85, 2, 1\"); } \
           compact_ccs_fall (ltt3) { values (\"-0.1, -0.5, 0.6, 0.8, 1, 2\"); } \
           compact_ccs_retain_rise (ltt3) { base_curves_group : \"ctbc1\"; \
             index_1 (\"0.1\"); index_2 (\"1.0\"); index_3 (\"init_current, peak_current\"); \
             values (\"0.3, 0.4\"); } } } }",
    );
    let (lib, diags) = read(&src);
    assert!(diags.is_empty(), "{diags:?}");
    let b = &lib.base_curves[0];
    assert_eq!(b.name, "ctbc1");
    assert_eq!(b.curve_type[0].value, "ccs_timing_half_curve");
    assert_eq!(nums(b.curve_x.as_ref().unwrap()), [0.2, 0.5, 0.8]);
    assert_eq!(b.curve_y.len(), 2);
    assert_eq!(b.curve_y[1].id, 2);
    assert_eq!(nums(&b.curve_y[1].values), [0.7, 0.4, 0.1]);
    let t = &lib.compact_lut_templates[0];
    assert_eq!(t.base_curves_group.as_ref().unwrap().value, "ctbc1");
    assert_eq!(t.variables[2], "curve_parameters");
    assert_eq!(nums(t.index_2.as_ref().unwrap()), [1.0, 2.0]);
    assert_eq!(
        t.index_3.as_ref().unwrap(),
        &[
            "init_current",
            "peak_current",
            "peak_voltage",
            "peak_time",
            "left_id",
            "right_id"
        ]
    );
    let rise = timing(&lib).compact_ccs_rise.as_ref().unwrap();
    assert_eq!(rise.template, "ltt3");
    assert_eq!(rise.base_curves_group.as_ref().unwrap().value, "ctbc1");
    assert_eq!(rise.values.len(), 2);
    assert_eq!(nums(&rise.values[1]), [0.15, 0.55, 0.65, 0.85, 2.0, 1.0]);
    let fall = timing(&lib).compact_ccs_fall.as_ref().unwrap();
    assert!(fall.base_curves_group.is_none());
    assert_eq!(nums(&fall.values[0])[0], -0.1);
    let retain = timing(&lib).compact_ccs_retain_rise.as_ref().unwrap();
    assert_eq!(retain.index_3.as_ref().unwrap().len(), 2);
    assert!(timing(&lib).compact_ccs_retain_fall.is_none());
}

#[test]
fn a_compact_retain_group_is_checked_against_its_own_indices() {
    let errors = read_err(&in_timing(
        "compact_ccs_retain_rise (t) { index_1 (\"0.1, 0.2\"); index_2 (\"1\"); \
         index_3 (\"init_current, peak_current\"); values (\"0.3, 0.4\"); }",
    ));
    assert_eq!(
        error_message(&errors, "LIB0009"),
        "table has 2 values but its indices need 4"
    );
}

#[test]
fn a_bad_base_curves_value_is_lib0007() {
    let errors = read_err(&in_lib("base_curves (b) { base_curve_type : steep; }"));
    assert!(
        error_message(&errors, "LIB0007").contains(
            "`base_curve_type`: `steep` is not `ccs_half_curve` or `ccs_timing_half_curve`"
        ),
        "{errors:?}"
    );
    let errors = read_err(&in_lib("base_curves (b) { curve_y (1.5, \"0.1\"); }"));
    assert!(
        error_message(&errors, "LIB0007")
            .contains("`curve_y`: the curve identifier is not a whole number"),
        "{errors:?}"
    );
    let errors = read_err(&in_lib(
        "base_curves (b) { curve_x (\"0.1\"); curve_x (\"0.2\"); }",
    ));
    assert!(
        error_message(&errors, "LIB0007").contains("`curve_x`: given twice in one group"),
        "{errors:?}"
    );
}

/// Every construct the CCS timing guide cites, and the groups of this change, are read.
#[test]
fn ccs_timing_constructs_are_supported() {
    let rows: Vec<_> = parse_inventory(sc_liberty::INVENTORY)
        .unwrap()
        .into_iter()
        .filter(|i| i.version == "CCST-3.4")
        .collect();
    assert_eq!(rows.len(), 4);
    for i in rows {
        let c = liberty::constructs::find(i.context, i.name).unwrap();
        assert_eq!(c.support, Support::Supported, "{} {}", i.context, i.name);
    }
    for (context, name) in [
        ("library", "output_current_template"),
        ("library", "base_curves"),
        ("library", "compact_lut_template"),
        ("output_current_template", "variable_3"),
        ("base_curves", "curve_y"),
        ("compact_lut_template", "index_3"),
        ("timing", "output_current_rise"),
        ("timing", "output_current_fall"),
        ("timing", "compact_ccs_rise"),
        ("timing", "compact_ccs_retain_fall"),
        ("timing", "receiver_capacitance"),
        ("timing", "receiver_capacitance1_rise"),
        ("timing", "receiver_capacitance2_fall"),
        ("output_current_rise", "vector"),
        ("output_current_fall", "vector"),
        ("vector", "reference_time"),
        ("vector", "index_3"),
        ("vector", "values"),
        ("compact_ccs_rise", "base_curves_group"),
        ("compact_ccs_retain_rise", "index_3"),
        ("pin", "receiver_capacitance"),
        ("receiver_capacitance", "when"),
        ("receiver_capacitance", "mode"),
        ("receiver_capacitance", "char_when_fall"),
        ("receiver_capacitance2_rise", "index_1"),
        ("receiver_capacitance2_rise", "values"),
    ] {
        let c = liberty::constructs::find(context, name)
            .unwrap_or_else(|| panic!("no row for {context} {name}"));
        assert_eq!(c.support, Support::Supported, "{context} {name}");
    }
}

/// What the model cannot hold stays classified with a note, and the reader says so.
#[test]
fn the_ccs_constructs_the_model_cannot_hold_are_still_noted() {
    for (context, name) in [
        ("timing", "receiver_capacitance_rise"),
        ("timing", "receiver_capacitance_fall"),
        ("receiver_capacitance", "receiver_capacitance_rise"),
        ("receiver_capacitance", "active_input_ccb"),
        ("receiver_capacitance_rise", "segment"),
        ("timing", "ccs_retain_rise"),
        ("output_current_template", "index3"),
    ] {
        let c = liberty::constructs::find(context, name)
            .unwrap_or_else(|| panic!("no row for {context} {name}"));
        assert_eq!(c.support, Support::Ignored, "{context} {name}");
        assert!(!c.note.is_empty(), "{context} {name}");
    }
    let (lib, diags) = read(&in_timing(
        "receiver_capacitance_rise (t) { segment : 1; values (\"1\"); } \
         ccs_retain_rise () { } \
         output_current_rise () { vector (cct) { values (\"1\"); } }",
    ));
    let notes: Vec<&str> = diags
        .iter()
        .filter(|d| d.code().as_str() == "LIB0005")
        .map(|d| d.message.as_str())
        .collect();
    for want in [
        "ignored `receiver_capacitance_rise` in `timing` (1 time): multisegment receiver model lost",
        "ignored `ccs_retain_rise` in `timing` (1 time): current model lost",
    ] {
        assert!(notes.contains(&want), "missing {want:?} in {notes:#?}");
    }
    // The vector itself is kept.
    let v = &timing(&lib).output_current_rise.as_ref().unwrap().vectors[0];
    assert_eq!(v.values.len(), 1);
}

#[test]
fn the_shapes_of_vectors_compact_rows_and_curves_are_checked() {
    let errors = read_err(&in_timing(
        "output_current_rise () { vector (cct) { index_1 (\"0.1, 0.2\"); } }",
    ));
    assert!(
        error_message(&errors, "LIB0007").contains("`index_1`: expected one number, found 2"),
        "{errors:?}"
    );
    // Four numbers in total fit one row of two parameters twice, but the rows are ragged.
    let errors = read_err(&in_timing(
        "compact_ccs_retain_rise (t) { index_1 (\"0.1, 0.2\"); index_2 (\"1\"); \
         index_3 (\"init_current, peak_current\"); values (\"1, 2, 3\", \"4\"); }",
    ));
    assert_eq!(
        error_message(&errors, "LIB0009"),
        "a row has 3 values but `index_3` names 2 parameters"
    );
    let errors = read_err(&in_lib(
        "base_curves (b) { curve_x (\"0.2, 0.5\"); curve_y (1, \"0.8, 0.5, 0.2\"); }",
    ));
    assert_eq!(
        error_message(&errors, "LIB0009"),
        "curve 1 has 3 values but `curve_x` has 2"
    );
    let errors = read_err(&in_lib(
        "base_curves (b) { curve_y (1, \"0.8\"); curve_y (1, \"0.5\"); }",
    ));
    assert!(
        error_message(&errors, "LIB0007").contains("curve identifier 1 given twice"),
        "{errors:?}"
    );
}

/// A library with the given text inside a cell.
fn in_cell(body: &str) -> String {
    in_lib(&format!("cell (c) {{ {body} }}"))
}

fn stage_text<'a>(src: &'a str, s: &CcsnStage) -> &'a str {
    &src[s.span.start as usize..s.span.end as usize]
}

#[test]
fn ccs_noise_stage_is_read() {
    let src = in_lib(
        "dc_current_template (dct) { variable_1 : input_voltage; variable_2 : output_voltage; \
           index_1 (\"0, 0.5, 1\"); index_2 (\"0, 1\"); } \
         cell (c) { \
           pin (a) { direction : input; \
             ccsn_first_stage () { is_needed : true; is_inverting : true; is_pass_gate : false; \
               stage_type : pull_down; miller_cap_rise : 0.0021; miller_cap_fall : 0.0017; \
               related_ccb_node : \"x1\"; when : \"b\"; mode (rw, read); \
               output_signal_level : vdd_core; \
               dc_current (dct) { index_1 (\"0, 0.5, 1\"); index_2 (\"0, 1\"); \
                 values (\"-1, -2, 0, 0, 2, 1\"); } \
               output_voltage_rise () { \
                 vector (ovt) { index_1 (0.05); index_2 (0.8); index_3 (\"0.1, 0.2, 0.3\"); \
                   values (\"0.0, 0.4, 0.9\"); } \
                 vector (ovt) { index_1 (0.1); index_2 (0.8); index_3 (\"0.1, 0.2\"); \
                   values (\"0.0, 0.6\"); } } \
               output_voltage_fall () { vector (ovt) { values (\"0.9, 0.2\"); } } \
               propagated_noise_low () { vector (pnt) { index_1 (0.1); index_2 (0.2); \
                 index_3 (3); index_4 (\"1, 2\"); values (\"0.01, 0.02\"); } } \
               propagated_noise_high () { vector (pnt) { values (\"0.3\"); } } } \
             ccsn_first_stage () { when : \"!b\"; is_needed : false; } } \
           pin (z) { direction : output; \
             ccsn_last_stage () { is_needed : true; is_inverting : false; stage_type : pull_up; \
               input_signal_level : vdd_io; } \
             timing () { related_pin : \"a\"; \
               ccsn_first_stage () { is_needed : true; } \
               ccsn_last_stage () { when : \"a\"; } } } \
           bus (q) { ccsn_last_stage () { is_needed : false; } } }",
    );
    let (lib, diags) = read(&src);
    assert!(diags.is_empty(), "{diags:?}");
    let tmpl = &lib.dc_current_templates[0];
    assert_eq!(tmpl.name, "dct");
    assert_eq!(tmpl.variables, ["input_voltage", "output_voltage"]);
    assert_eq!(tmpl.index.iter().map(Vec::len).collect::<Vec<_>>(), [3, 2]);

    let pin = &lib.cells[0].pins[0];
    assert_eq!(pin.ccsn_first_stage.len(), 2);
    assert_eq!(pin.ccsn_last_stage.len(), 0);
    let stage = &pin.ccsn_first_stage[0];
    assert_eq!(stage.is_needed, Some(true));
    assert_eq!(stage.is_inverting, Some(true));
    assert_eq!(stage.is_pass_gate, Some(false));
    assert_eq!(stage.stage_type.as_ref().unwrap().value, "pull_down");
    assert_eq!(stage.miller_cap_rise.as_ref().unwrap().value, 0.0021);
    assert_eq!(stage.miller_cap_fall.as_ref().unwrap().value, 0.0017);
    assert_eq!(stage.related_ccb_node.as_ref().unwrap().value, "x1");
    assert_eq!(stage.when.as_ref().unwrap().value, "b");
    let (mode, value) = stage.mode.as_ref().unwrap();
    assert_eq!((mode.value.as_str(), value.value.as_str()), ("rw", "read"));
    assert_eq!(
        stage.output_signal_level.as_ref().unwrap().value,
        "vdd_core"
    );
    assert!(stage.input_signal_level.is_none());
    let dc = stage.dc_current.as_ref().unwrap();
    assert_eq!(dc.template, "dct");
    assert_eq!(dc.index.iter().map(Vec::len).collect::<Vec<_>>(), [3, 2]);
    assert_eq!(nums(&dc.values), [-1.0, -2.0, 0.0, 0.0, 2.0, 1.0]);
    let rise = stage.output_voltage_rise.as_ref().unwrap();
    assert_eq!(rise.vectors.len(), 2);
    assert_eq!(rise.vectors[0].template.as_deref(), Some("ovt"));
    assert_eq!(nums(rise.vectors[0].index_1.as_ref().unwrap()), [0.05]);
    assert_eq!(nums(rise.vectors[0].index_2.as_ref().unwrap()), [0.8]);
    assert_eq!(
        nums(rise.vectors[0].index_3.as_ref().unwrap()),
        [0.1, 0.2, 0.3]
    );
    assert_eq!(nums(&rise.vectors[1].values), [0.0, 0.6]);
    assert_eq!(
        nums(&stage.output_voltage_fall.as_ref().unwrap().vectors[0].values),
        [0.9, 0.2]
    );
    let low = &stage.propagated_noise_low.as_ref().unwrap().vectors[0];
    assert_eq!(nums(low.index_3.as_ref().unwrap()), [3.0]);
    assert_eq!(nums(low.index_4.as_ref().unwrap()), [1.0, 2.0]);
    assert_eq!(nums(&low.values), [0.01, 0.02]);
    assert_eq!(
        nums(&stage.propagated_noise_high.as_ref().unwrap().vectors[0].values),
        [0.3]
    );
    // The span is the group in the file; the second group of the pin is a separate stage.
    let text = stage_text(&src, stage);
    assert!(
        text.starts_with("ccsn_first_stage ()") && text.contains("vdd_core") && text.ends_with('}'),
        "{text}"
    );
    let second = &pin.ccsn_first_stage[1];
    assert_eq!(second.when.as_ref().unwrap().value, "!b");
    assert_eq!(second.is_needed, Some(false));
    assert!(second.dc_current.is_none() && second.stage_type.is_none());

    let z = &lib.cells[0].pins[1];
    let last = &z.ccsn_last_stage[0];
    assert_eq!(last.is_inverting, Some(false));
    assert_eq!(last.stage_type.as_ref().unwrap().value, "pull_up");
    assert_eq!(last.input_signal_level.as_ref().unwrap().value, "vdd_io");
    assert!(last.is_pass_gate.is_none());
    // The timing group keeps its own stages.
    let tm = &z.timing[0];
    assert_eq!(tm.ccsn_first_stage.len(), 1);
    assert_eq!(tm.ccsn_last_stage[0].when.as_ref().unwrap().value, "a");
    // A bus keeps the last stage of its pins.
    let bus = &lib.cells[0].buses[0];
    assert_eq!(bus.attrs.ccsn_last_stage[0].is_needed, Some(false));
}

#[test]
fn ccs_noise_stage_values_are_checked() {
    let stage = |body: &str| in_cell(&format!("pin (a) {{ ccsn_first_stage () {{ {body} }} }}"));
    let errors = read_err(&stage("stage_type : sideways;"));
    assert_eq!(
        error_message(&errors, "LIB0007"),
        "`stage_type`: `sideways` is not `pull_up`, `pull_down` or `both`"
    );
    let errors = read_err(&stage("is_needed : maybe;"));
    assert_eq!(
        error_message(&errors, "LIB0007"),
        "`is_needed`: `maybe` is not `true` or `false`"
    );
    let errors = read_err(&stage("is_needed : true; is_needed : false;"));
    assert_eq!(
        error_message(&errors, "LIB0007"),
        "`is_needed`: given twice in one group"
    );
    let errors = read_err(&stage("miller_cap_rise : big;"));
    assert!(
        error_message(&errors, "LIB0007").starts_with("`miller_cap_rise`: `big` is not a number"),
        "{errors:?}"
    );
    // The noise vectors have one number for each index but the last.
    let errors = read_err(&stage(
        "propagated_noise_high () { vector (t) { index_2 (\"0.1, 0.2\"); } }",
    ));
    assert_eq!(
        error_message(&errors, "LIB0007"),
        "`index_2`: expected one number, found 2"
    );
    let errors = read_err(&stage(
        "output_voltage_rise () { vector (t) { index_1 (0.1); index_2 (1); \
         index_3 (\"1, 2, 3\"); values (\"1, 2\"); } }",
    ));
    assert_eq!(
        error_message(&errors, "LIB0009"),
        "table has 2 values but its indices need 3"
    );
    let errors = read_err(&stage(
        "dc_current (t) { index_1 (\"0, 1\"); index_2 (\"0, 1\"); values (\"1, 2, 3\"); }",
    ));
    assert_eq!(
        error_message(&errors, "LIB0009"),
        "table has 3 values but its indices need 4"
    );
    let errors = read_err(&stage("dc_current (t) { } dc_current (t) { }"));
    assert_eq!(
        error_message(&errors, "LIB0007"),
        "a `ccsn_first_stage` group can have only one `dc_current` group"
    );
    let errors = read_err(&stage(
        "output_voltage_rise () { } output_voltage_rise () { }",
    ));
    assert_eq!(
        error_message(&errors, "LIB0007"),
        "a `ccsn_first_stage` group can have only one `output_voltage_rise` group"
    );
    let errors = read_err(&stage("mode (rw);"));
    assert!(
        error_message(&errors, "LIB0007").starts_with("`mode`: expected two values"),
        "{errors:?}"
    );
}

fn dynamic(lib: &Library) -> &sc_liberty::DynamicCurrent {
    &lib.cells[0].dynamic_current[0]
}

#[test]
fn ccs_power_dynamic_current_is_read() {
    let src = in_lib(
        "pg_current_template (pgt) { variable_1 : input_net_transition; \
           variable_2 : total_output_net_capacitance; variable_3 : time; \
           index_1 (\"0.1, 0.2\"); index_2 (\"1, 2\"); index_3 (\"0, 1, 2\"); } \
         cell (c) { dynamic_current () { when : \"a & !b\"; related_inputs : \"a\"; \
           related_outputs : \"y z\"; typical_capacitances (\"1.5, 2.5\"); \
           switching_group () { input_switching_condition (rise); \
             output_switching_condition (rise, fall); \
             min_input_switching_count : 1; max_input_switching_count : 3; \
             pg_current (vdd) { \
               vector (pgt) { reference_time : 0.04; index_output : \"y\"; index_1 (0.1); \
                 index_2 (1); index_3 (\"0, 1, 2\"); values (\"0.1, 0.5, 0.2\"); } \
               vector (pgt) { index_1 (0.2); index_2 (1); index_3 (\"0, 1\"); \
                 values (\"0.2, 0.4\"); } } \
             pg_current (vss) { \
               compact_ccs_power (pgt) { base_curves_group : bc; index_output : \"y\"; \
                 index_1 (\"0.1, 0.2\"); index_2 (\"1\"); \
                 index_3 (\"init_time, init_current, end_time, end_current\"); \
                 values (\"0, 0.1, 2, 0.0\", \"0, 0.2, 1, 0.0\"); } } } \
           switching_group () { input_switching_condition (fall); } } \
           dynamic_current () { related_inputs : \"b\"; } }",
    );
    let (lib, diags) = read(&src);
    assert!(diags.is_empty(), "{diags:?}");
    assert_eq!(lib.cells[0].dynamic_current.len(), 2);
    let dyn_group = dynamic(&lib);
    assert_eq!(dyn_group.when.as_ref().unwrap().value, "a & !b");
    assert_eq!(dyn_group.related_inputs.as_ref().unwrap().value, "a");
    assert_eq!(dyn_group.related_outputs.as_ref().unwrap().value, "y z");
    assert_eq!(
        nums(dyn_group.typical_capacitances.as_ref().unwrap()),
        [1.5, 2.5]
    );
    assert_eq!(dyn_group.switching_groups.len(), 2);
    let sw = &dyn_group.switching_groups[0];
    assert_eq!(sw.input_switching_condition.as_ref().unwrap().value, "rise");
    assert_eq!(
        sw.output_switching_condition
            .iter()
            .map(|w| w.value.as_str())
            .collect::<Vec<_>>(),
        ["rise", "fall"]
    );
    assert_eq!(sw.min_input_switching_count, Some(1));
    assert_eq!(sw.max_input_switching_count, Some(3));
    assert_eq!(sw.pg_currents.len(), 2);
    let vdd = &sw.pg_currents[0];
    assert_eq!(vdd.pg_pin, "vdd");
    assert_eq!(vdd.compact_ccs_power.len(), 0);
    assert_eq!(vdd.vectors.len(), 2);
    let vec = &vdd.vectors[0];
    assert_eq!(vec.template.as_deref(), Some("pgt"));
    assert_eq!(vec.reference_time.as_ref().unwrap().value.value, 0.04);
    assert_eq!(vec.index_output.as_ref().unwrap().value, "y");
    assert_eq!(nums(vec.index_3.as_ref().unwrap()), [0.0, 1.0, 2.0]);
    assert_eq!(nums(&vec.values), [0.1, 0.5, 0.2]);
    let vss = &sw.pg_currents[1];
    assert_eq!(vss.pg_pin, "vss");
    let compact = &vss.compact_ccs_power[0];
    assert_eq!(compact.template, "pgt");
    assert_eq!(compact.base_curves_group.as_ref().unwrap().value, "bc");
    assert_eq!(compact.index_output.as_ref().unwrap().value, "y");
    assert!(matches!(&compact.index_1, Some(IndexList::Numbers(n)) if nums(n) == [0.1, 0.2]));
    assert!(matches!(&compact.index_2, Some(IndexList::Numbers(n)) if nums(n) == [1.0]));
    assert_eq!(
        compact.index_3,
        Some(IndexList::Names(
            ["init_time", "init_current", "end_time", "end_current"]
                .map(String::from)
                .to_vec()
        ))
    );
    assert!(compact.index_4.is_none());
    assert_eq!(compact.values.len(), 2);
    assert_eq!(nums(&compact.values[1]), [0.0, 0.2, 1.0, 0.0]);
    let text = &src[vdd.span.start as usize..vdd.span.end as usize];
    assert!(
        text.starts_with("pg_current (vdd)") && text.ends_with('}'),
        "{text}"
    );
    // The second group has no switching group but the first has one without a pg_current.
    assert_eq!(
        dyn_group.switching_groups[1]
            .input_switching_condition
            .as_ref()
            .unwrap()
            .value,
        "fall"
    );
    assert_eq!(dyn_group.switching_groups[1].pg_currents.len(), 0);
    assert!(lib.cells[0].dynamic_current[1].when.is_none());
}

#[test]
fn ccs_power_dynamic_current_values_are_checked() {
    let group = |body: &str| {
        in_cell(&format!(
            "dynamic_current () {{ switching_group () {{ {body} }} }}"
        ))
    };
    let errors = read_err(&group("input_switching_condition (up);"));
    assert_eq!(
        error_message(&errors, "LIB0007"),
        "`input_switching_condition`: `up` is not `rise` or `fall`"
    );
    let errors = read_err(&group("input_switching_condition (rise, fall);"));
    assert_eq!(
        error_message(&errors, "LIB0007"),
        "`input_switching_condition`: expected one of `rise` or `fall`"
    );
    let errors = read_err(&group("min_input_switching_count : 1.5;"));
    assert_eq!(
        error_message(&errors, "LIB0007"),
        "`min_input_switching_count`: expected a whole number"
    );
    // A vector of a supply pin may have any index lengths, and its shape is checked.
    let errors = read_err(&group(
        "pg_current (vdd) { vector (t) { index_1 (\"0.1, 0.2\"); index_2 (1); \
         index_3 (\"0, 1, 2\"); values (\"1, 2, 3\"); } }",
    ));
    assert_eq!(
        error_message(&errors, "LIB0009"),
        "table has 3 values but its indices need 6"
    );
    // Rows of a compact group are one for each combination of the numeric indices.
    let errors = read_err(&group(
        "pg_current (vdd) { compact_ccs_power (t) { index_1 (\"0.1, 0.2\"); index_2 (\"1, 2\"); \
         index_3 (\"init_time, init_current\"); values (\"0, 1\", \"0, 1\", \"0, 1\"); } }",
    ));
    assert_eq!(
        error_message(&errors, "LIB0009"),
        "`values` has 3 rows but the indices need 4"
    );
    // The indices of a vector depend on the group it is in.
    let errors = read_err(&in_timing(
        "output_current_rise () { vector (t) { index_4 (1); } }",
    ));
    assert!(
        error_message(&errors, "LIB0007").starts_with("`index_4`: a driver vector has no"),
        "{errors:?}"
    );
    let errors = read_err(&in_cell(
        "pin (a) { ccsn_first_stage () { propagated_noise_low () { vector (t) { reference_time : 1; } } } }",
    ));
    assert!(
        error_message(&errors, "LIB0007").starts_with("`reference_time`: a noise vector has no"),
        "{errors:?}"
    );
    // An index holds numbers or names, and the names come last.
    let errors = read_err(&group(
        "pg_current (vdd) { compact_ccs_power (t) { index_1 (\"0.1, x\"); } }",
    ));
    assert_eq!(
        error_message(&errors, "LIB0007"),
        "`index_1`: an index holds numbers or names of curve parameters, not both"
    );
    let errors = read_err(&group(
        "pg_current (vdd) { compact_ccs_power (t) { index_1 (\"init_time, init_current\"); \
         index_2 (\"1\"); } }",
    ));
    assert_eq!(
        error_message(&errors, "LIB0007"),
        "`index_1` names curve parameters but another index follows it"
    );
    // A `value` belongs to the `pg_current` group of a `leakage_current` group only.
    let errors = read_err(&group("pg_current (vdd) { value : 1; }"));
    assert_eq!(
        error_message(&errors, "LIB0007"),
        "`value`: only the `pg_current` group of a `leakage_current` group has attributes"
    );
    let errors = read_err(&in_cell(
        "leakage_current () { pg_current (vdd) { vector (t) { values (\"1\"); } } }",
    ));
    assert_eq!(
        error_message(&errors, "LIB0007"),
        "`vector` is not a group of this `pg_current` group"
    );
    let errors = read_err(&in_cell(
        "dynamic_current () { when : \"a\"; when : \"b\"; }",
    ));
    assert_eq!(
        error_message(&errors, "LIB0007"),
        "`when`: given twice in one group"
    );
}

#[test]
fn ccs_intrinsic_parasitic_and_leakage_current_are_read() {
    let src = in_cell(
        "intrinsic_parasitic () { when : \"a\"; reference_pg_pin : vdd; mode (rw, read); \
           intrinsic_capacitance (vdd) { value : 0.3; reference_pg_pin : vss; \
             lut_values (vt) { index_1 (\"0.6, 0.8, 1.0\"); values (\"0.1, 0.2, 0.4\"); } } \
           intrinsic_resistance (vdd) { related_output : \"y\"; value : 12; \
             reference_pg_pin : vss; \
             lut_values (vt) { index_1 (\"0.8, 1.0\"); values (\"30, 20\"); } } \
           total_capacitance (vdd) { value : 0.7; } \
           total_capacitance (vss) { value : 0.9; } } \
         intrinsic_parasitic () { } \
         leakage_current () { when : \"a\"; value : 0.01; mode (rw, read); \
           pg_current (vdd) { value : 0.02; } pg_current (vss) { value : -0.02; } \
           gate_leakage (a) { input_low_value : -0.5; input_high_value : 0.6; } \
           gate_leakage (b) { zero_value : -0.1; one_value : 0.2; } } \
         leakage_current () { }",
    );
    let (lib, diags) = read(&src);
    assert!(diags.is_empty(), "{diags:?}");
    let cell = &lib.cells[0];
    assert_eq!(cell.intrinsic_parasitic.len(), 2);
    let par = &cell.intrinsic_parasitic[0];
    assert_eq!(par.when.as_ref().unwrap().value, "a");
    assert_eq!(par.reference_pg_pin.as_ref().unwrap().value, "vdd");
    assert_eq!(par.mode.as_ref().unwrap().1.value, "read");
    let cap = &par.intrinsic_capacitance[0];
    assert_eq!(cap.pg_pin, "vdd");
    assert_eq!(cap.value.as_ref().unwrap().value, 0.3);
    assert_eq!(cap.reference_pg_pin.as_ref().unwrap().value, "vss");
    let lut = cap.lut_values.as_ref().unwrap();
    assert_eq!(lut.template, "vt");
    assert_eq!(nums(lut.index_1.as_ref().unwrap()), [0.6, 0.8, 1.0]);
    assert_eq!(nums(&lut.values), [0.1, 0.2, 0.4]);
    let res = &par.intrinsic_resistance[0];
    assert_eq!(res.pg_pin, "vdd");
    assert_eq!(res.related_output.as_ref().unwrap().value, "y");
    assert_eq!(res.value.as_ref().unwrap().value, 12.0);
    assert_eq!(nums(&res.lut_values.as_ref().unwrap().values), [30.0, 20.0]);
    assert_eq!(par.total_capacitance.len(), 2);
    assert_eq!(par.total_capacitance[1].pg_pin, "vss");
    assert_eq!(par.total_capacitance[1].value.as_ref().unwrap().value, 0.9);
    assert!(cell.intrinsic_parasitic[1].when.is_none());

    assert_eq!(cell.leakage_current.len(), 2);
    let leak = &cell.leakage_current[0];
    assert_eq!(leak.when.as_ref().unwrap().value, "a");
    assert_eq!(leak.value.as_ref().unwrap().value, 0.01);
    assert_eq!(leak.mode.as_ref().unwrap().0.value, "rw");
    assert_eq!(leak.pg_currents.len(), 2);
    assert_eq!(leak.pg_currents[1].pg_pin, "vss");
    assert_eq!(leak.pg_currents[1].value.as_ref().unwrap().value, -0.02);
    assert_eq!(leak.gate_leakage.len(), 2);
    let gate = &leak.gate_leakage[0];
    assert_eq!(gate.pin, "a");
    assert_eq!(gate.input_low_value.as_ref().unwrap().value, -0.5);
    assert_eq!(gate.input_high_value.as_ref().unwrap().value, 0.6);
    assert!(gate.zero_value.is_none() && gate.one_value.is_none());
    let gate = &leak.gate_leakage[1];
    assert_eq!(gate.zero_value.as_ref().unwrap().value, -0.1);
    assert_eq!(gate.one_value.as_ref().unwrap().value, 0.2);
    assert!(gate.input_low_value.is_none());
    assert!(cell.leakage_current[1].when.is_none());
}

#[test]
fn ccs_intrinsic_and_leakage_values_are_checked() {
    let errors = read_err(&in_cell(
        "intrinsic_parasitic () { intrinsic_capacitance (vdd) { \
         lut_values (vt) { index_1 (\"0.8, 1.0\"); values (\"0.1\"); } } }",
    ));
    assert_eq!(
        error_message(&errors, "LIB0009"),
        "table has 1 values but its indices need 2"
    );
    let errors = read_err(&in_cell(
        "intrinsic_parasitic () { intrinsic_resistance (vdd) { \
         lut_values (a) { } lut_values (b) { } } }",
    ));
    assert_eq!(
        error_message(&errors, "LIB0007"),
        "an `intrinsic_resistance` group can have only one `lut_values` group"
    );
    let errors = read_err(&in_cell(
        "leakage_current () { gate_leakage (a) { one_value : high; } }",
    ));
    assert!(
        error_message(&errors, "LIB0007").starts_with("`one_value`: `high` is not a number"),
        "{errors:?}"
    );
    let errors = read_err(&in_cell(
        "leakage_current () { gate_leakage (a) { one_value : 1; one_value : 2; } }",
    ));
    assert_eq!(
        error_message(&errors, "LIB0007"),
        "`one_value`: given twice in one group"
    );
    let errors = read_err(&in_cell(
        "leakage_current () { pg_current () { value : 1; } }",
    ));
    assert_eq!(
        error_message(&errors, "LIB0007"),
        "`pg_current`: expected exactly one argument"
    );
}

/// Every construct the noise and power guides cite, and the groups of this change, are read,
/// except the memory description, which the model cannot hold.
#[test]
fn ccs_noise_and_power_constructs_are_supported() {
    let rows: Vec<_> = parse_inventory(sc_liberty::INVENTORY)
        .unwrap()
        .into_iter()
        .filter(|i| i.version == "CCSN-1.4" || i.version == "CCSP-5.0")
        .collect();
    assert_eq!(rows.len(), 9);
    for i in rows {
        let c = liberty::constructs::find(i.context, i.name).unwrap();
        let memory = i.context == "memory" || (i.context == "cell" && i.name == "memory");
        let want = if memory {
            Support::Ignored
        } else {
            Support::Supported
        };
        assert_eq!(c.support, want, "{} {}", i.context, i.name);
    }
    for (context, name) in [
        ("library", "dc_current_template"),
        ("dc_current_template", "variable_3"),
        ("pin", "ccsn_first_stage"),
        ("pin", "ccsn_last_stage"),
        ("timing", "ccsn_first_stage"),
        ("timing", "ccsn_last_stage"),
        ("bus", "ccsn_last_stage"),
        ("ccsn_first_stage", "is_pass_gate"),
        ("ccsn_first_stage", "output_signal_level"),
        ("ccsn_first_stage", "miller_cap_fall"),
        ("ccsn_first_stage", "dc_current"),
        ("ccsn_first_stage", "propagated_noise_high"),
        ("ccsn_last_stage", "input_signal_level"),
        ("ccsn_last_stage", "stage_type"),
        ("ccsn_last_stage", "is_pass_gate"),
        ("ccsn_last_stage", "mode"),
        ("ccsn_last_stage", "output_voltage_fall"),
        ("output_voltage_rise", "vector"),
        ("propagated_noise_low", "vector"),
        ("vector", "index_4"),
        ("vector", "index_output"),
        ("cell", "dynamic_current"),
        ("cell", "intrinsic_parasitic"),
        ("cell", "leakage_current"),
        ("dynamic_current", "switching_group"),
        ("dynamic_current", "typical_capacitances"),
        ("switching_group", "pg_current"),
        ("switching_group", "max_input_switching_count"),
        ("pg_current", "vector"),
        ("pg_current", "compact_ccs_power"),
        ("pg_current", "value"),
        ("compact_ccs_power", "index_4"),
        ("compact_ccs_power", "values"),
        ("intrinsic_parasitic", "total_capacitance"),
        ("intrinsic_capacitance", "lut_values"),
        ("intrinsic_resistance", "related_output"),
        ("total_capacitance", "value"),
        ("lut_values", "values"),
        ("leakage_current", "gate_leakage"),
        ("gate_leakage", "input_high_value"),
    ] {
        let c = liberty::constructs::find(context, name)
            .unwrap_or_else(|| panic!("no row for {context} {name}"));
        assert_eq!(c.support, Support::Supported, "{context} {name}");
    }
}

/// What the model cannot hold stays classified with a note, and the reader says so.
#[test]
fn the_noise_and_power_constructs_the_model_cannot_hold_are_still_noted() {
    for (context, name) in [
        ("cell", "memory"),
        ("cell", "pg_setting_definition"),
        ("dynamic_current", "event"),
        ("pin", "input_ccb"),
        ("pin", "output_ccb"),
        ("input_ccb", "is_needed"),
        ("receiver_capacitance", "active_input_ccb"),
        ("ccsn_first_stage", "propagated_noise_rise"),
        ("output_voltage_fall", "index_1"),
        ("propagated_noise_high", "values"),
    ] {
        let c = liberty::constructs::find(context, name)
            .unwrap_or_else(|| panic!("no row for {context} {name}"));
        assert_eq!(c.support, Support::Ignored, "{context} {name}");
        assert!(!c.note.is_empty(), "{context} {name}");
    }
    let (lib, diags) = read(&in_lib(
        "cell (c) { memory () { type : ram; address_width : 4; } \
           pin (a) { input_ccb (x) { is_needed : true; } \
             ccsn_first_stage () { propagated_noise_rise () { } \
               output_voltage_fall () { index_1 (\"1\"); vector (t) { values (\"1\"); } } } } }",
    ));
    let notes: Vec<&str> = diags
        .iter()
        .filter(|d| d.code().as_str() == "LIB0005")
        .map(|d| d.message.as_str())
        .collect();
    for want in [
        "ignored `memory` in `cell` (1 time): memory description lost",
        "ignored `input_ccb` in `pin` (1 time): ",
        "ignored `propagated_noise_rise` in `ccsn_first_stage` (1 time): a name in the list of the manual that its syntax does not show; the stage has `propagated_noise_low` and `propagated_noise_high`",
        "ignored `index_1` in `output_voltage_fall` (1 time): the manual lists the indices under the group, they are given in its `vector` groups",
    ] {
        assert!(
            notes.iter().any(|n| n.starts_with(want)),
            "missing {want:?} in {notes:#?}"
        );
    }
    // The vector inside the stage is kept.
    let stage = &lib.cells[0].pins[0].ccsn_first_stage[0];
    assert_eq!(
        stage.output_voltage_fall.as_ref().unwrap().vectors[0]
            .values
            .len(),
        1
    );
}
