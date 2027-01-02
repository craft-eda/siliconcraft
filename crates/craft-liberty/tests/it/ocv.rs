//! The OCV and statistical tables of Liberty are read, not dropped: the `ocv_derate` groups with
//! their templates and the variation tables of a timing group (`ocv_sigma_*`,
//! `ocv_mean_shift_*`, `ocv_skewness_*`, `ocv_std_dev_*`). User Guide Volume 1 R-2020.09 (p695 to
//! p725) and Reference Manual R-2020.09, pages in the inventory. The libraries are written by
//! hand.
#![allow(clippy::unwrap_used, reason = "test code")]

use std::fmt::Write as _;

use craft_api::diag::Diagnostic;
use craft_format::coverage::{Support, parse_inventory};
use craft_liberty::{
    self as liberty, Library, OcvArc, OcvDerateType, OcvPath, OcvRf, OcvStat, OcvVariable,
    SigmaType, Timing,
};

fn read(src: &str) -> (Library, Vec<Diagnostic>) {
    liberty::read(src.as_bytes(), "t.lib").unwrap()
}

fn read_err(src: &str) -> Vec<Diagnostic> {
    liberty::read(src.as_bytes(), "t.lib").unwrap_err()
}

fn in_lib(body: &str) -> String {
    format!("library (l) {{ delay_model : table_lookup; {body} }}")
}

fn in_timing(body: &str) -> String {
    in_lib(&format!(
        "cell (c) {{ pin (z) {{ direction : output; timing () {{ related_pin : \"a\"; {body} }} }} }}"
    ))
}

fn timing(lib: &Library) -> &Timing {
    &lib.cells[0].pins[0].timing[0]
}

fn nums(v: &[craft_text::num::Num]) -> Vec<f64> {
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

const DERATE_LIB: &str = "\
    ocv_arc_depth : 1.5; default_ocv_derate_group : base; default_ocv_derate_distance_group : dist; \
    ocv_table_template (depth_dist) { variable_1 : path_depth; variable_2 : path_distance; \
      index_1 (\"1, 2, 4\"); index_2 (\"10, 20\"); } \
    ocv_table_template (dist_only) { variable_1 : path_distance; index_1 (\"5, 50\"); } \
    ocv_derate (base) { \
      ocv_derate_factors (depth_dist) { rf_type : rise; derate_type : early; path_type : clock; \
        index_1 (\"1, 2, 4\"); index_2 (\"10, 20\"); \
        values (\"0.97, 0.96\", \"0.95, 0.94\", \"0.93, 0.92\"); } \
      ocv_derate_factors (scalar) { rf_type : rise_and_fall; derate_type : late; \
        path_type : clock_and_data; values (\"1.07\"); } } \
    cell (c) { ocv_derate_group : mine; ocv_derate_distance_group : dist; ocv_arc_depth : 2.5; \
      ocv_derate (mine) { ocv_derate_factors (dist_only) { rf_type : fall; derate_type : late; \
        path_type : data; index_1 (\"5, 50\"); values (\"1.02, 1.04\"); } } \
      pin (z) { direction : output; timing () { related_pin : \"a\"; ocv_arc_depth : 3.5; } } }";

#[test]
fn ocv_derate_group_is_read() {
    let (lib, diags) = read(&in_lib(DERATE_LIB));
    assert!(
        diags.iter().all(|d| d.code().as_str() == "LIB0011"),
        "{diags:?}"
    );
    assert_eq!(lib.ocv_arc_depth.as_ref().unwrap().value, 1.5);
    assert_eq!(lib.default_ocv_derate_group.as_ref().unwrap().value, "base");
    assert_eq!(
        lib.default_ocv_derate_distance_group
            .as_ref()
            .unwrap()
            .value,
        "dist"
    );
    assert_eq!(lib.ocv_table_templates.len(), 2);
    let t = &lib.ocv_table_templates[0];
    assert_eq!(t.name, "depth_dist");
    assert_eq!(t.variable_1, Some(OcvVariable::PathDepth));
    assert_eq!(t.variable_2, Some(OcvVariable::PathDistance));
    assert_eq!(nums(t.index_1.as_ref().unwrap()), [1.0, 2.0, 4.0]);
    assert_eq!(nums(t.index_2.as_ref().unwrap()), [10.0, 20.0]);
    let t = &lib.ocv_table_templates[1];
    assert_eq!(t.variable_1, Some(OcvVariable::PathDistance));
    assert_eq!(t.variable_2, None);

    assert_eq!(lib.ocv_derates.len(), 1);
    let d = &lib.ocv_derates[0];
    assert_eq!(d.name, "base");
    assert_eq!(d.factors.len(), 2);
    let f = &d.factors[0];
    assert_eq!(f.template, "depth_dist");
    assert_eq!(f.rf_type, Some(OcvRf::Rise));
    assert_eq!(f.derate_type, Some(OcvDerateType::Early));
    assert_eq!(f.path_type, Some(OcvPath::Clock));
    assert_eq!(nums(&f.values), [0.97, 0.96, 0.95, 0.94, 0.93, 0.92]);
    let f = &d.factors[1];
    assert_eq!(f.template, "scalar");
    assert_eq!(f.rf_type, Some(OcvRf::RiseAndFall));
    assert_eq!(f.derate_type, Some(OcvDerateType::Late));
    assert_eq!(f.path_type, Some(OcvPath::ClockAndData));
    assert!(f.index_1.is_none());
    assert_eq!(nums(&f.values), [1.07]);

    let c = &lib.cells[0];
    assert_eq!(c.ocv_derate_group.as_ref().unwrap().value, "mine");
    assert_eq!(c.ocv_derate_distance_group.as_ref().unwrap().value, "dist");
    assert_eq!(c.ocv_arc_depth.as_ref().unwrap().value, 2.5);
    assert_eq!(c.ocv_derates.len(), 1);
    let f = &c.ocv_derates[0].factors[0];
    assert_eq!(f.rf_type, Some(OcvRf::Fall));
    assert_eq!(f.path_type, Some(OcvPath::Data));
    assert_eq!(nums(f.index_1.as_ref().unwrap()), [5.0, 50.0]);
    assert_eq!(timing(&lib).ocv_arc_depth.as_ref().unwrap().value, 3.5);
}

#[test]
fn ocv_sigma_tables_are_read_with_their_sigma_type() {
    let (lib, diags) = read(&in_timing(
        "ocv_sigma_cell_rise (t) { sigma_type : early; index_1 (\"0.1, 0.2\"); \
           index_2 (\"1, 2\"); index_3 (\"3, 4\"); values (\"1, 2, 3, 4\", \"5, 6, 7, 8\"); } \
         ocv_sigma_cell_fall (t) { sigma_type : late; values (\"0.5\"); } \
         ocv_sigma_rise_transition (t) { values (\"0.25\"); } \
         ocv_sigma_fall_constraint (t) { index_1 (\"1, 2\"); values (\"0.1, 0.2\"); } \
         ocv_sigma_retain_rise_slew (t) { sigma_type : early_and_late; values (\"0.3\"); }",
    ));
    assert!(
        diags.iter().all(|d| d.code().as_str() == "LIB0011"),
        "{diags:?}"
    );
    let t = &timing(&lib).ocv_tables;
    assert_eq!(t.len(), 5);
    assert_eq!((t[0].stat, t[0].arc), (OcvStat::Sigma, OcvArc::CellRise));
    assert_eq!(t[0].sigma_type.as_ref().unwrap().value, SigmaType::Early);
    assert_eq!(t[0].table.template, "t");
    assert_eq!(t[0].table.index.len(), 3);
    assert_eq!(
        nums(&t[0].table.values),
        [1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0]
    );
    assert_eq!((t[1].stat, t[1].arc), (OcvStat::Sigma, OcvArc::CellFall));
    assert_eq!(t[1].sigma_type.as_ref().unwrap().value, SigmaType::Late);
    assert!(
        t[2].sigma_type.is_none(),
        "absent stays None (early_and_late)"
    );
    assert_eq!(t[2].arc, OcvArc::RiseTransition);
    assert_eq!(
        (t[3].stat, t[3].arc),
        (OcvStat::Sigma, OcvArc::FallConstraint)
    );
    assert_eq!(nums(&t[3].table.values), [0.1, 0.2]);
    assert_eq!(t[4].arc, OcvArc::RetainRiseSlew);
    assert_eq!(
        t[4].sigma_type.as_ref().unwrap().value,
        SigmaType::EarlyAndLate
    );
}

#[test]
fn moment_tables_are_read_in_file_order() {
    let (lib, _) = read(&in_timing(
        "ocv_mean_shift_cell_rise (t) { values (\"1\"); } \
         ocv_skewness_retaining_fall (t) { values (\"2\"); } \
         ocv_std_dev_fall_constraint (t) { index_1 (\"1, 2\"); values (\"3, 4\"); } \
         ocv_std_dev_retain_fall_slew (t) { values (\"5\"); }",
    ));
    let got: Vec<_> = timing(&lib)
        .ocv_tables
        .iter()
        .map(|t| (t.stat, t.arc))
        .collect();
    assert_eq!(
        got,
        [
            (OcvStat::MeanShift, OcvArc::CellRise),
            (OcvStat::Skewness, OcvArc::RetainingFall),
            (OcvStat::StdDev, OcvArc::FallConstraint),
            (OcvStat::StdDev, OcvArc::RetainFallSlew),
        ]
    );
}

#[test]
fn a_variation_table_with_its_own_indices_has_its_values_checked() {
    let errors = read_err(&in_timing(
        "ocv_std_dev_cell_rise (t) { index_1 (\"1, 2\"); index_2 (\"1, 2\"); values (\"1, 2, 3\"); }",
    ));
    assert_eq!(
        error_message(&errors, "LIB0009"),
        "table has 3 values but its indices need 4"
    );
}

/// All 40 names, written out here and not taken from the reader's own list: each one gives its
/// own statistic and nominal table, and its own values.
#[test]
#[allow(clippy::cast_precision_loss, reason = "a count of a few dozen")]
fn every_variation_table_name_gives_its_statistic_and_arc() {
    let stats = [
        ("ocv_sigma", OcvStat::Sigma),
        ("ocv_mean_shift", OcvStat::MeanShift),
        ("ocv_skewness", OcvStat::Skewness),
        ("ocv_std_dev", OcvStat::StdDev),
    ];
    let arcs = [
        ("cell_rise", OcvArc::CellRise),
        ("cell_fall", OcvArc::CellFall),
        ("rise_transition", OcvArc::RiseTransition),
        ("fall_transition", OcvArc::FallTransition),
        ("rise_constraint", OcvArc::RiseConstraint),
        ("fall_constraint", OcvArc::FallConstraint),
        ("retaining_rise", OcvArc::RetainingRise),
        ("retaining_fall", OcvArc::RetainingFall),
        ("retain_rise_slew", OcvArc::RetainRiseSlew),
        ("retain_fall_slew", OcvArc::RetainFallSlew),
    ];
    let mut body = String::new();
    let mut want = Vec::new();
    for (prefix, stat) in stats {
        for (suffix, arc) in arcs {
            let n = want.len() + 1;
            let _ = write!(body, "{prefix}_{suffix} (t) {{ values (\"{n}\"); }} ");
            want.push((stat, arc, n as f64));
        }
    }
    let (lib, diags) = read(&in_timing(&body));
    assert!(
        diags.iter().all(|d| d.code().as_str() == "LIB0011"),
        "{diags:?}"
    );
    let got: Vec<_> = timing(&lib)
        .ocv_tables
        .iter()
        .map(|t| (t.stat, t.arc, t.table.values[0].value))
        .collect();
    assert_eq!(got, want);
}

#[test]
fn a_bad_sigma_type_or_a_repeat_is_lib0007() {
    let errors = read_err(&in_timing(
        "ocv_sigma_cell_rise (t) { sigma_type : middle; values (\"1\"); }",
    ));
    assert_eq!(
        error_message(&errors, "LIB0007"),
        "`sigma_type`: `middle` is not `early`, `late` or `early_and_late`"
    );
    let errors = read_err(&in_timing(
        "ocv_sigma_cell_rise (t) { sigma_type : early; sigma_type : late; values (\"1\"); }",
    ));
    assert_eq!(
        error_message(&errors, "LIB0007"),
        "`sigma_type`: given twice in one group"
    );
}

#[test]
fn sigma_type_in_a_constraint_table_is_an_error() {
    // The manual says not to give it there (User Guide Volume 1, p704; Reference Manual, p360).
    for table in ["ocv_sigma_rise_constraint", "ocv_sigma_fall_constraint"] {
        let errors = read_err(&in_timing(&format!(
            "{table} (t) {{ sigma_type : early; values (\"1\"); }}"
        )));
        assert_eq!(
            error_message(&errors, "LIB0004"),
            "`sigma_type` is not supported: the reference says not to give `sigma_type` in a \
             constraint table (User Guide Volume 1, p704)",
            "{table}"
        );
        assert!(
            errors.iter().all(|d| d.code().as_str() != "LIB0006"),
            "{errors:?}"
        );
    }
}

#[test]
fn variable_2_equal_to_variable_1_is_lib0024() {
    for v in ["path_depth", "path_distance"] {
        let errors = read_err(&in_lib(&format!(
            "ocv_table_template (t) {{ variable_1 : {v}; variable_2 : {v}; index_1 (\"1\"); }}"
        )));
        assert_eq!(
            error_message(&errors, "LIB0024"),
            format!("`ocv_table_template` `t` gives `{v}` as `variable_1` and as `variable_2`")
        );
        assert!(
            errors.iter().all(|d| d.code().as_str() != "LIB0018"),
            "{errors:?}"
        );
    }
}

#[test]
fn derate_values_outside_the_published_words_are_lib0007() {
    for (attr, word, want) in [
        (
            "rf_type",
            "both",
            "`both` is not `rise`, `fall` or `rise_and_fall`",
        ),
        ("derate_type", "mid", "`mid` is not `early` or `late`"),
        (
            "path_type",
            "net",
            "`net` is not `clock`, `data` or `clock_and_data`",
        ),
    ] {
        let errors = read_err(&in_lib(&format!(
            "ocv_derate (d) {{ ocv_derate_factors (s) {{ {attr} : {word}; values (\"1\"); }} }}"
        )));
        assert_eq!(
            error_message(&errors, "LIB0007"),
            format!("`{attr}`: {want}")
        );
    }
    let errors = read_err(&in_lib(
        "ocv_table_template (t) { variable_1 : path_height; index_1 (\"1\"); }",
    ));
    assert_eq!(
        error_message(&errors, "LIB0007"),
        "`variable_1`: `path_height` is not `path_depth` or `path_distance`"
    );
}

#[test]
fn missing_required_parts_are_lib0018() {
    let errors = read_err(&in_lib("ocv_table_template (t) { index_1 (\"1\"); }"));
    assert_eq!(
        error_message(&errors, "LIB0018"),
        "`ocv_table_template` `t` has no `variable_1`"
    );
    let errors = read_err(&in_lib("ocv_derate (d) { }"));
    assert_eq!(
        error_message(&errors, "LIB0018"),
        "`ocv_derate` `d` has no `ocv_derate_factors` group"
    );
    let errors = read_err(&in_lib(
        "ocv_derate (d) { ocv_derate_factors (s) { rf_type : rise; values (\"1\"); } }",
    ));
    let msgs: Vec<_> = errors
        .iter()
        .filter(|d| d.code().as_str() == "LIB0018")
        .map(|d| d.message.as_str())
        .collect();
    assert_eq!(
        msgs,
        [
            "`ocv_derate_factors` `s` has no `derate_type`",
            "`ocv_derate_factors` `s` has no `path_type`"
        ]
    );
}

#[test]
fn derate_factors_with_indices_have_their_values_checked() {
    let errors = read_err(&in_lib(
        "ocv_derate (d) { ocv_derate_factors (s) { rf_type : rise; derate_type : late; \
           path_type : data; index_1 (\"1, 2\"); index_2 (\"1, 2, 3\"); values (\"1, 2, 3\"); } }",
    ));
    assert_eq!(
        error_message(&errors, "LIB0009"),
        "table has 3 values but its indices need 6"
    );
}

#[test]
fn an_attribute_given_twice_is_lib0007() {
    let errors = read_err(&in_lib("ocv_arc_depth : 1; ocv_arc_depth : 2;"));
    assert_eq!(
        error_message(&errors, "LIB0007"),
        "`ocv_arc_depth`: given twice in one group"
    );
}

/// Every construct of the inventory that belongs to the OCV and statistical tables is read.
#[test]
fn ocv_constructs_are_supported() {
    let rows: Vec<_> = parse_inventory(craft_liberty::INVENTORY)
        .unwrap()
        .into_iter()
        .filter(|i| {
            i.name.starts_with("ocv_")
                || i.context.starts_with("ocv_")
                || matches!(
                    i.name,
                    "default_ocv_derate_group" | "default_ocv_derate_distance_group" | "sigma_type"
                )
        })
        .collect();
    assert!(rows.len() > 200, "{}", rows.len());
    for i in rows {
        let c = liberty::constructs::find(i.context, i.name)
            .unwrap_or_else(|| panic!("no row for {} {}", i.context, i.name));
        // The reference says not to give `sigma_type` in a constraint table.
        let want = if i.name == "sigma_type" && i.context.ends_with("_constraint") {
            Support::Error
        } else {
            Support::Supported
        };
        assert_eq!(c.support, want, "{} {}", i.context, i.name);
    }
}
