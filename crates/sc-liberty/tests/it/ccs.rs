//! The CCS timing groups of Liberty are read, not dropped: the driver model (`output_current_*`
//! with its `vector` groups), the receiver model (`receiver_capacitance*`) and the compact
//! model (`compact_ccs_*`, `base_curves`, `compact_lut_template`). Reference Manual R-2020.09,
//! User Guide Volume 1 and the CCS timing guide, pages in the inventory. No kit has CCS data, so
//! the libraries here are written by hand.
#![allow(clippy::unwrap_used, reason = "test code")]

use sc_api::diag::Diagnostic;
use sc_format::coverage::{Support, parse_inventory};
use sc_liberty::{self as liberty, Library, Pin, Timing};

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
        ("vector", "index_4"),
        ("vector", "index_output"),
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
         output_current_rise () { vector (cct) { index_4 (1); values (\"1\"); } }",
    ));
    let notes: Vec<&str> = diags
        .iter()
        .filter(|d| d.code().as_str() == "LIB0005")
        .map(|d| d.message.as_str())
        .collect();
    for want in [
        "ignored `receiver_capacitance_rise` in `timing` (1 time): multisegment receiver model lost",
        "ignored `ccs_retain_rise` in `timing` (1 time): current model lost",
        "ignored `index_4` in `vector` (1 time): data of a dropped group lost",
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
