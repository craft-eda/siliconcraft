//! One test per code: the model that raises it and the message that names the place.

use sc_sdf::{CheckKind, Edge, Entry, RValue, Sdf, WriteError, codes, write};

use crate::{check, edge, iopath, one, port, t, tp, tpc};

fn fails(sdf: &Sdf) -> WriteError {
    let mut out = Vec::new();
    let err = write(sdf, &mut out).unwrap_err();
    assert!(out.is_empty(), "nothing is written on an error");
    assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
    err.get_ref()
        .and_then(|e| e.downcast_ref::<WriteError>())
        .unwrap()
        .clone()
}

fn setup(values: Vec<RValue>) -> Entry {
    Entry::Check(check(
        CheckKind::Setup,
        Some(tp(port("D"))),
        tp(edge(Edge::Posedge, "CLK")),
        values,
    ))
}

#[test]
fn a_value_that_is_not_finite_is_sdf0001() {
    let e = fails(&one(vec![iopath(
        None,
        port("A"),
        "Y",
        vec![RValue::Single(f64::NAN)],
    )]));
    assert_eq!(e.code, codes::SDF0001);
    assert!(
        e.message.contains("cell cell instance u1: IOPATH A Y"),
        "{e}"
    );
    let e = fails(&one(vec![setup(vec![t(1.0, f64::INFINITY, 2.0)])]));
    assert_eq!(e.code, codes::SDF0001);
}

#[test]
fn a_negative_limit_is_sdf0002_only_where_the_grammar_forbids_it() {
    let e = fails(&one(vec![setup(vec![t(-1.0, 2.0, 3.0)])]));
    assert_eq!(e.code, codes::SDF0002);
    assert!(
        e.message.contains("SETUP CLK") && e.message.contains("-1"),
        "{e}"
    );
    // A negative delay, and a negative limit of SETUPHOLD, are legal; -0 is not negative.
    let ok = one(vec![
        iopath(None, port("A"), "Y", vec![RValue::Single(-5.0)]),
        setup(vec![RValue::Single(-0.0)]),
        Entry::Check(check(
            CheckKind::SetupHold,
            Some(tp(port("D"))),
            tp(edge(Edge::Posedge, "CLK")),
            vec![RValue::Single(-5.0), RValue::Single(9.0)],
        )),
    ]);
    let mut out = Vec::new();
    write(&ok, &mut out).unwrap();
}

#[test]
fn a_wrong_length_is_sdf0003() {
    let e = fails(&one(vec![iopath(
        None,
        port("A"),
        "Y",
        vec![RValue::Empty; 4],
    )]));
    assert_eq!(e.code, codes::SDF0003);
    assert!(e.message.contains("4 values"), "{e}");
    let e = fails(&one(vec![setup(vec![RValue::Empty, RValue::Empty])]));
    assert_eq!(e.code, codes::SDF0003);
    assert!(e.message.contains("2 limits"), "{e}");
}

#[test]
fn a_check_that_does_not_fit_its_form_is_sdf0004() {
    let clk = || tp(edge(Edge::Posedge, "CLK"));
    let width_with_data = Entry::Check(check(
        CheckKind::Width,
        Some(tp(port("D"))),
        clk(),
        vec![RValue::Empty],
    ));
    let setup_without_data =
        Entry::Check(check(CheckKind::Setup, None, clk(), vec![RValue::Empty]));
    let mut scond_on_setup = check(
        CheckKind::Setup,
        Some(tp(port("D"))),
        clk(),
        vec![RValue::Empty],
    );
    scond_on_setup.scond = Some("E".into());
    let mut both = check(
        CheckKind::SetupHold,
        Some(tpc(port("D"), "E")),
        clk(),
        vec![RValue::Empty, RValue::Empty],
    );
    both.ccond = Some("E".into());
    for (entry, part) in [
        (width_with_data, "WIDTH has one port"),
        (setup_without_data, "SETUP has two port"),
        (
            Entry::Check(scond_on_setup),
            "only for SETUPHOLD and RECREM",
        ),
        (Entry::Check(both), "a condition on a port and SCOND"),
    ] {
        let e = fails(&one(vec![entry]));
        assert_eq!(e.code, codes::SDF0004);
        assert!(e.message.contains(part), "{e}");
    }
}

#[test]
fn single_values_with_triples_are_sdf0005() {
    let e = fails(&one(vec![
        iopath(None, port("A"), "Y", vec![RValue::Single(1.0)]),
        iopath(None, port("B"), "Y", vec![t(1.0, 2.0, 3.0)]),
    ]));
    assert_eq!(e.code, codes::SDF0005);
}

#[test]
fn text_the_grammar_cannot_hold_is_sdf0006() {
    let v = || vec![RValue::Single(1.0)];
    for sdf in [
        one(vec![iopath(None, port("a b"), "Y", v())]),
        one(vec![iopath(None, port(""), "Y", v())]),
        one(vec![iopath(None, port("A"), "Y(", v())]),
        one(vec![iopath(Some("(a"), port("A"), "Y", v())]),
        one(vec![iopath(Some("a)"), port("A"), "Y", v())]),
        one(vec![iopath(Some("  "), port("A"), "Y", v())]),
        one(vec![iopath(Some("a\nb"), port("A"), "Y", v())]),
        one(vec![iopath(Some(" a"), port("A"), "Y", v())]),
        one(vec![iopath(None, port("a-b"), "Y", v())]),
        one(vec![iopath(None, port(r"a\ b"), "Y", v())]),
        one(vec![iopath(None, port("x[a]"), "Y", v())]),
        one(vec![iopath(None, port("x[1]y"), "Y", v())]),
        one(vec![iopath(None, port("*"), "Y", v())]),
        one(vec![Entry::Check(check(
            CheckKind::Setup,
            Some(tpc(port("D"), "a & b")),
            tp(edge(Edge::Posedge, "CLK")),
            v(),
        ))]),
        one(vec![Entry::Check(check(
            CheckKind::Setup,
            Some(tpc(port("D"), "a == 2")),
            tp(edge(Edge::Posedge, "CLK")),
            v(),
        ))]),
    ] {
        assert_eq!(fails(&sdf).code, codes::SDF0006);
    }
    let mut sdf = one(vec![]);
    sdf.cells[0].celltype = r"a\".into();
    let e = fails(&sdf);
    assert_eq!(e.code, codes::SDF0006);
    assert!(e.message.contains("ends in a backslash"), "{e}");
    let mut sdf = one(vec![]);
    sdf.cells[0].celltype = "a\nb".into();
    let e = fails(&sdf);
    assert_eq!(e.code, codes::SDF0006);
    assert!(e.message.contains("cell type"), "{e}");
    let mut sdf = one(vec![]);
    sdf.cells[0].instance = sc_sdf::Instance::Path("u 1".into());
    assert_eq!(fails(&sdf).code, codes::SDF0006);
}

#[test]
fn a_value_without_a_number_is_sdf0007() {
    let e = fails(&one(vec![iopath(
        None,
        port("A"),
        "Y",
        vec![RValue::Triple {
            min: None,
            typ: None,
            max: None,
        }],
    )]));
    assert_eq!(e.code, codes::SDF0007);
    let mut sdf = one(vec![]);
    sdf.header.voltage = Some(RValue::Empty);
    let e = fails(&sdf);
    assert_eq!(e.code, codes::SDF0007);
    assert!(e.message.contains("VOLTAGE"), "{e}");
}

#[test]
fn check_conditions_of_the_grammar_are_written() {
    let v = || vec![RValue::Single(1.0)];
    for cond in ["a", "~a", "!a", "a == 1", "a !== 1'b0", "x[3] != 0"] {
        let sdf = one(vec![Entry::Check(check(
            CheckKind::Setup,
            Some(tpc(port("D"), cond)),
            tp(edge(Edge::Posedge, "CLK")),
            v(),
        ))]);
        write(&sdf, &mut Vec::new()).unwrap();
    }
}

#[test]
fn limits_of_setuphold_and_recrem_must_add_up_above_zero_sdf0009() {
    let sh = |a, b| {
        one(vec![Entry::Check(check(
            CheckKind::RecRem,
            Some(tp(port("R"))),
            tp(edge(Edge::Posedge, "CLK")),
            vec![a, b],
        ))])
    };
    write(
        &sh(RValue::Single(-5.0), RValue::Single(9.0)),
        &mut Vec::new(),
    )
    .unwrap();
    let e = fails(&sh(RValue::Single(-5.0), RValue::Single(5.0)));
    assert_eq!(e.code, codes::SDF0009);
    assert!(e.message.contains("RECREM CLK"), "{e}");
    let e = fails(&sh(t(1.0, 1.0, 1.0), t(2.0, -3.0, 2.0)));
    assert_eq!(e.code, codes::SDF0009);
}

#[test]
fn a_file_without_a_cell_is_sdf0008() {
    let mut sdf = one(vec![]);
    sdf.cells.clear();
    assert_eq!(fails(&sdf).code, codes::SDF0008);
}

#[test]
fn every_code_is_explained_once_with_its_severity() {
    let mut seen = Vec::new();
    for info in codes::CODES {
        assert!(!seen.contains(&info.code.as_str()));
        seen.push(info.code.as_str());
        assert!(
            info.explanation.ends_with("Severity: error."),
            "{}",
            info.code.as_str()
        );
        assert_eq!(info.explanation.matches("Severity:").count(), 1);
    }
    assert_eq!(seen.len(), 9);
}
