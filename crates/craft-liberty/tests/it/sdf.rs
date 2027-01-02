//! The SDF attributes of Liberty are read, not dropped: `sdf_cond`, `sdf_cond_start`,
//! `sdf_cond_end` and `sdf_edges` of a timing group, `sdf_cond` of `min_pulse_width` and
//! `minimum_period` (Reference Manual R-2020.09, p312 to p315 and p320 to p328). The libraries
//! are written by hand.
#![allow(clippy::unwrap_used, reason = "test code")]

use craft_api::diag::Diagnostic;
use craft_liberty::{self as liberty, Library, SdfEdges};

fn read(src: &str) -> (Library, Vec<Diagnostic>) {
    liberty::read(src.as_bytes(), "t.lib").unwrap()
}

fn read_err(src: &str) -> Vec<Diagnostic> {
    liberty::read(src.as_bytes(), "t.lib").unwrap_err()
}

fn in_pin(body: &str) -> String {
    format!(
        "library (l) {{ delay_model : table_lookup; cell (c) {{ pin (z) {{ direction : output; \
         {body} }} }} }}"
    )
}

fn in_timing(body: &str) -> String {
    in_pin(&format!("timing () {{ related_pin : \"a\"; {body} }}"))
}

#[test]
fn sdf_cond_is_read_on_timing_arcs() {
    let (lib, diags) = read(&in_timing(
        "when : \"b\"; sdf_cond : \"b == 1'b1\"; sdf_cond_start : \"s == 1'b0\"; \
         sdf_cond_end : \"e == 1'b1\"; sdf_edges : start_edge;",
    ));
    let t = &lib.cells[0].pins[0].timing[0];
    assert_eq!(t.when.as_deref(), Some("b"));
    assert_eq!(t.sdf_cond.as_ref().unwrap().value, "b == 1'b1");
    assert_eq!(t.sdf_cond_start.as_ref().unwrap().value, "s == 1'b0");
    assert_eq!(t.sdf_cond_end.as_ref().unwrap().value, "e == 1'b1");
    assert_eq!(t.sdf_edges.as_ref().unwrap().value, SdfEdges::StartEdge);
    // Nothing of the four attributes is dropped with a note.
    assert!(
        diags.iter().all(|d| !d.message.contains("sdf_")),
        "{diags:?}"
    );
}

#[test]
fn a_timing_group_without_sdf_attributes_has_none() {
    let (lib, _) = read(&in_timing("timing_type : combinational;"));
    let t = &lib.cells[0].pins[0].timing[0];
    assert!(t.sdf_cond.is_none() && t.sdf_cond_start.is_none() && t.sdf_cond_end.is_none());
    assert!(t.sdf_edges.is_none());
}

#[test]
fn sdf_edges_values_are_checked() {
    for w in SdfEdges::ALL {
        let (lib, _) = read(&in_timing(&format!("sdf_edges : {};", w.word())));
        assert_eq!(
            lib.cells[0].pins[0].timing[0]
                .sdf_edges
                .as_ref()
                .unwrap()
                .value,
            w
        );
    }
    let errors = read_err(&in_timing("sdf_edges : both_edge;"));
    let d = errors
        .iter()
        .find(|d| d.code().as_str() == "LIB0007")
        .unwrap();
    assert!(
        d.message
            .starts_with("`sdf_edges`: `both_edge` is not `noedge`"),
        "{}",
        d.message
    );
    let errors = read_err(&in_timing("sdf_edges : noedge; sdf_edges : end_edge;"));
    let d = errors
        .iter()
        .find(|d| d.code().as_str() == "LIB0007")
        .unwrap();
    assert_eq!(d.message, "`sdf_edges`: given twice in one group");
}

#[test]
fn the_conditions_of_the_pulse_and_period_checks_are_read() {
    let (lib, diags) = read(&in_pin(
        "min_pulse_width () { constraint_high : 0.2; constraint_low : 0.3; when : \"SE\"; \
         sdf_cond : \"SE == 1'b1\"; } \
         minimum_period () { constraint : 0.8; when : \"!SE\"; sdf_cond : \"SE == 1'b0\"; }",
    ));
    let p = &lib.cells[0].pins[0];
    let w = &p.min_pulse_width[0];
    assert_eq!(w.constraint_high.as_ref().unwrap().value, 0.2);
    assert_eq!(w.constraint_low.as_ref().unwrap().value, 0.3);
    assert_eq!(w.when.as_ref().unwrap().value, "SE");
    assert_eq!(w.sdf_cond.as_ref().unwrap().value, "SE == 1'b1");
    let m = &p.minimum_period[0];
    assert_eq!(m.constraint.as_ref().unwrap().value, 0.8);
    assert_eq!(m.when.as_ref().unwrap().value, "!SE");
    assert_eq!(m.sdf_cond.as_ref().unwrap().value, "SE == 1'b0");
    assert!(
        diags.iter().all(
            |d| !d.message.contains("min_pulse_width") && !d.message.contains("minimum_period")
        ),
        "{diags:?}"
    );
}

#[test]
fn a_repeated_sdf_cond_is_lib0007() {
    let errors = read_err(&in_pin(
        "minimum_period () { constraint : 1; sdf_cond : \"a\"; sdf_cond : \"b\"; }",
    ));
    assert!(errors.iter().any(|d| d.code().as_str() == "LIB0007"));
}

#[test]
fn a_pulse_group_with_an_argument_is_lib0007() {
    let errors = read_err(&in_pin("min_pulse_width (x) { constraint_high : 1; }"));
    assert!(errors.iter().any(|d| d.code().as_str() == "LIB0007"));
}
