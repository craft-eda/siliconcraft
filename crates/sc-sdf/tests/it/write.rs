//! The writer: layout, order, units, exactness.

use sc_sdf::{
    Cell, CheckKind, Edge, Entry, Instance, PortSpec, RValue, Sdf, TimeScale, WriteError,
    model::{ScaleNumber, ScaleUnit},
    write,
};

use crate::{check, edge, iopath, one, port, sample, text, tp};

/// A backslash in a quoted text stands for itself (1497 3.2.6): only the double quote is escaped,
/// so `a\b` is written as it is, `\"` as a backslash and an escaped quote, and the reader of the
/// tests gives the model back. A text that ends in a backslash would escape the closing quote
/// and is not written.
#[test]
fn a_backslash_in_a_cell_type_stands_for_itself() {
    for (celltype, written) in [
        (r"a\b", r#"(CELLTYPE "a\b")"#),
        (r#"a\"b"#, r#"(CELLTYPE "a\\"b")"#),
        (r"\\x", r#"(CELLTYPE "\\x")"#),
    ] {
        let mut sdf = one(vec![]);
        sdf.cells[0].celltype = celltype.into();
        let out = text(&sdf);
        assert!(out.contains(written), "{written}\n{out}");
        assert_eq!(sc_sdf::testing::parse(&out).unwrap(), sdf);
    }
    let mut sdf = one(vec![]);
    sdf.cells[0].celltype = r"a\".into();
    let mut out = Vec::new();
    assert!(write(&sdf, &mut out).is_err());
    assert!(out.is_empty());
}

#[test]
fn golden_of_a_small_design() {
    assert_eq!(text(&sample()), include_str!("../golden/small.sdf"));
}

fn scaled(number: ScaleNumber, unit: ScaleUnit, v: f64) -> String {
    let mut sdf = one(vec![iopath(None, port("A"), "Y", vec![RValue::Single(v)])]);
    sdf.header.timescale = TimeScale { number, unit };
    text(&sdf)
}

#[test]
fn values_are_written_in_the_timescale_unit() {
    use ScaleNumber::{Hundred, One, Ten};
    use ScaleUnit::{Fs, Ms, Ns, Ps, S, Us};
    // 0.1 ps in ns is 0.0001: a float division would give 0.00010000000000000002.
    for (n, u, v, want) in [
        (One, Ns, 12.5, "(IOPATH A Y (0.0125))"),
        (One, Ns, 0.1, "(IOPATH A Y (0.0001))"),
        (Ten, Ps, 12.5, "(IOPATH A Y (1.25))"),
        (One, Ps, 12.5, "(IOPATH A Y (12.5))"),
        (Hundred, Fs, 12.5, "(IOPATH A Y (125))"),
        (One, Fs, 0.3, "(IOPATH A Y (300))"),
        (One, Us, 12.5, "(IOPATH A Y (0.0000125))"),
        (One, Ms, 1_500_000_000.0, "(IOPATH A Y (1.5))"),
        (One, S, 3.0, "(IOPATH A Y (0.000000000003))"),
        (Hundred, Ps, 250.0, "(IOPATH A Y (2.5))"),
        (One, Ns, -2500.0, "(IOPATH A Y (-2.5))"),
    ] {
        let out = scaled(n, u, v);
        assert!(out.contains(want), "{n:?} {u:?} {v}: {out}");
    }
    let out = scaled(One, Ns, 12.5);
    assert!(out.contains("(TIMESCALE 1 ns)"), "{out}");
    // The same time written for two units reads back as the same picoseconds.
    for v in [0.1, 0.7, 12.5, 1_234_567.891, 3e-7, 1e15] {
        for (n, u) in [(One, Ns), (Ten, Ps), (One, Fs), (Hundred, Us)] {
            let mut sdf = one(vec![iopath(None, port("A"), "Y", vec![RValue::Single(v)])]);
            sdf.header.timescale = TimeScale { number: n, unit: u };
            let back = sc_sdf::testing::parse(&text(&sdf)).unwrap();
            assert_eq!(back, sdf, "{v} in {n:?} {u:?}");
        }
    }
}

#[test]
fn a_single_value_is_written_as_one_number() {
    let sdf = one(vec![iopath(
        None,
        port("A"),
        "Y",
        vec![RValue::Single(500.0), RValue::Single(-0.0)],
    )]);
    let out = text(&sdf);
    assert!(out.contains("(IOPATH A Y (0.5) (0))\n"), "{out}");
    let part = one(vec![iopath(
        None,
        port("A"),
        "Y",
        vec![
            RValue::Triple {
                min: Some(100.0),
                typ: None,
                max: Some(300.0),
            },
            RValue::Triple {
                min: None,
                typ: Some(200.0),
                max: None,
            },
            RValue::Empty,
        ],
    )]);
    let out = text(&part);
    assert!(
        out.contains("(IOPATH A Y (0.1::0.3) (:0.2:) ())\n"),
        "{out}"
    );
}

#[test]
fn escaped_names_are_written_as_given() {
    let sdf = Sdf {
        cells: vec![Cell {
            celltype: "odd \"cell\" name".into(),
            instance: Instance::Path(r"a\/b\.u\-1[3]".into()),
            entries: vec![
                iopath(
                    Some(r"(bus\[0\] & \en\-able)"),
                    port(r"in[2]"),
                    r"o\-ut",
                    vec![RValue::Single(1.0)],
                ),
                Entry::Interconnect {
                    from: r"a\/b\.u\-1/o\-ut".into(),
                    to: r"top\)x/i".into(),
                    values: vec![RValue::Single(1.0)],
                },
            ],
        }],
        ..one(vec![])
    };
    let out = text(&sdf);
    for want in [
        "(CELLTYPE \"odd \\\"cell\\\" name\")",
        r"(INSTANCE a\/b\.u\-1[3])",
        r"(COND (bus\[0\] & \en\-able) (IOPATH in[2] o\-ut (0.001)))",
        r"(INTERCONNECT a\/b\.u\-1/o\-ut top\)x/i (0.001))",
    ] {
        assert!(out.contains(want), "{want}\n{out}");
    }
    assert_eq!(sc_sdf::testing::parse(&out).unwrap(), sdf);
}

#[test]
fn the_output_is_identical_for_the_same_model() {
    let a = text(&sample());
    assert_eq!(a, text(&sample()));
    assert_eq!(a, text(&sample().clone()));
    // The text is canonical: reading it and writing it again gives the same bytes.
    let back = sc_sdf::testing::parse(&a).unwrap();
    assert_eq!(text(&back), a);
}

#[test]
fn runs_of_delays_and_checks_keep_their_order() {
    let d = |p: &str| iopath(None, port(p), "Y", vec![RValue::Single(1000.0)]);
    let c = Entry::Check(check(
        CheckKind::Setup,
        Some(tp(port("D"))),
        tp(edge(Edge::Posedge, "CLK")),
        vec![RValue::Single(2000.0)],
    ));
    let out = text(&one(vec![d("A"), d("B"), c.clone(), c, d("C")]));
    let want = "    (DELAY
      (ABSOLUTE
        (IOPATH A Y (1))
        (IOPATH B Y (1))
      )
    )
    (TIMINGCHECK
      (SETUP D (posedge CLK) (2))
      (SETUP D (posedge CLK) (2))
    )
    (DELAY
      (ABSOLUTE
        (IOPATH C Y (1))
      )
    )
";
    assert!(out.contains(want), "{out}");
}

#[test]
fn instances_and_edges_are_written_in_their_forms() {
    let mut sdf = one(vec![iopath(
        None,
        PortSpec {
            edge: Some(Edge::Z2Zero),
            port: "A".into(),
        },
        "Y",
        vec![RValue::Single(1000.0)],
    )]);
    sdf.cells[0].instance = Instance::All;
    sdf.header.divider = sc_sdf::Divider::Period;
    let out = text(&sdf);
    assert!(out.contains("(INSTANCE *)\n"), "{out}");
    assert!(out.contains("(DIVIDER .)\n"), "{out}");
    assert!(out.contains("(IOPATH (z0 A) Y (1))\n"), "{out}");
}

#[test]
fn an_unwritable_model_writes_nothing() {
    let mut sdf = sample();
    sdf.cells[3].entries[1] = Entry::Interconnect {
        from: "a".into(),
        to: "b c".into(),
        values: vec![RValue::Single(1.0)],
    };
    let mut out = Vec::new();
    let err = write(&sdf, &mut out).unwrap_err();
    assert!(out.is_empty());
    let e = err
        .get_ref()
        .and_then(|e| e.downcast_ref::<WriteError>())
        .unwrap();
    assert_eq!(e.code.as_str(), "SDF0006");
    assert!(e.message.contains("cell small"), "{}", e.message);
}

#[test]
fn a_cell_by_cell_file_is_the_file_of_the_whole_model() {
    let sdf = sample();
    let mut w = sc_sdf::Writer::new(&sdf.header, Vec::new()).unwrap();
    for c in &sdf.cells {
        w.cell(c).unwrap();
    }
    let out = String::from_utf8(w.finish().unwrap()).unwrap();
    assert_eq!(out, text(&sdf));
}

#[test]
fn a_cell_by_cell_file_refuses_what_the_whole_file_refuses() {
    let code = |e: std::io::Error| -> String {
        e.get_ref()
            .and_then(|e| e.downcast_ref::<WriteError>())
            .map(|e| e.code.as_str().to_owned())
            .unwrap()
    };
    let single = one(vec![iopath(
        None,
        port("A"),
        "Y",
        vec![RValue::Single(1.0)],
    )]);
    let triple = one(vec![iopath(
        None,
        port("A"),
        "Y",
        vec![RValue::Triple {
            min: Some(1.0),
            typ: None,
            max: Some(2.0),
        }],
    )]);
    let mut w = sc_sdf::Writer::new(&single.header, Vec::new()).unwrap();
    w.cell(&single.cells[0]).unwrap();
    let before = w.cell(&triple.cells[0]).unwrap_err();
    assert_eq!(code(before), "SDF0005");
    let empty = sc_sdf::Writer::new(&single.header, Vec::new()).unwrap();
    assert_eq!(code(empty.finish().unwrap_err()), "SDF0008");
    // A bad cell writes none of its bytes.
    let mut bad = single.cells[0].clone();
    bad.instance = Instance::Path("a b".into());
    let mut w = sc_sdf::Writer::new(&single.header, Vec::new()).unwrap();
    assert_eq!(code(w.cell(&bad).unwrap_err()), "SDF0006");
    w.cell(&single.cells[0]).unwrap();
    assert_eq!(
        String::from_utf8(w.finish().unwrap()).unwrap(),
        text(&single)
    );
}

#[test]
fn escape_name_escapes_the_dividers_and_brackets() {
    assert_eq!(sc_sdf::escape_name("u$1_x"), "u$1_x");
    assert_eq!(sc_sdf::escape_name("a/b.c"), "a\\/b\\.c");
    assert_eq!(sc_sdf::escape_name("q[3]"), "q\\[3\\]");
    assert_eq!(sc_sdf::escape_name("a\\b"), "a\\\\b");
    // What it escapes the writer accepts; a space or a non-ASCII letter it does not.
    let mut sdf = one(vec![iopath(
        None,
        port("A"),
        "Y",
        vec![RValue::Single(1.0)],
    )]);
    sdf.cells[0].instance = Instance::Path(sc_sdf::escape_name("blk[1]/u.x"));
    assert!(sc_sdf::check(&sdf).is_ok());
    sdf.cells[0].instance = Instance::Path(sc_sdf::escape_name("a b"));
    assert!(sc_sdf::check(&sdf).is_err());
    sdf.cells[0].instance = Instance::Path(sc_sdf::escape_name("\u{e4}"));
    assert!(sc_sdf::check(&sdf).is_err());
}
