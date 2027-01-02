//! Files written from the text of Annex I of IEEE Std 1801-2018, and the model they give.

use craft_api::diag::Severity;
use sc_saif::{Attr, Body, Content, Edge, Expr, Kind, PortDirective, TimeUnit, Timescale, Toggle};

use crate::{backward, codes, library, ok, rtl, top};

fn port(name: &str) -> Expr {
    Expr::Port(name.into())
}

fn and(a: Expr, b: Expr) -> Expr {
    Expr::And(vec![a, b])
}

#[test]
fn backward_header_of_the_annex_example() {
    let (s, notes) = ok(&backward(""));
    assert_eq!(s.kind, Kind::Backward);
    let h = &s.header;
    assert_eq!(h.version, "2.0");
    assert_eq!(h.lib_marker, None);
    assert_eq!(h.direction, "backward");
    assert_eq!(h.design.as_deref(), Some("alu"));
    assert_eq!(h.date.as_deref(), Some("Fri Jan 18 10:30:00 PDT 2002"));
    assert_eq!(h.vendor.as_deref(), Some("SAIF'R'US Corp."));
    assert_eq!(h.program_name.as_deref(), Some("saifgenerator"));
    assert_eq!(h.program_version.as_deref(), Some("1.0"));
    assert_eq!(h.divider, '/');
    assert_eq!(
        h.timescale,
        Some(Timescale {
            factor: 1,
            unit: TimeUnit::Ns
        })
    );
    assert_eq!(h.duration, Some(5000.0));
    assert!(notes.is_empty(), "{notes:?}");
    assert_eq!(s.content, Content::Backward(vec![]));
}

#[test]
fn timescale_scales_every_time_value() {
    let text = backward("").replace("(TIMESCALE 1 ns)", "(TIMESCALE 100 us)");
    let (s, _) = ok(&text);
    let ts = s.header.timescale.unwrap();
    assert_eq!(ts.factor, 100);
    assert_eq!(ts.unit, TimeUnit::Us);
    // 100 us in femtoseconds: 100 * 1e9.
    assert_eq!(ts.femtoseconds(), 100_000_000_000);
    for (kw, fs) in [
        ("s", 1_000_000_000_000_000u64),
        ("ms", 1_000_000_000_000),
        ("us", 1_000_000_000),
        ("ns", 1_000_000),
        ("ps", 1_000),
        ("fs", 1),
    ] {
        let t = backward("").replace("1 ns", &format!("10 {kw}"));
        let ts = ok(&t).0.header.timescale.unwrap();
        assert_eq!(ts.femtoseconds(), 10 * fs, "{kw}");
    }
}

#[test]
fn net_specification_of_the_annex_example() {
    let (s, _) = ok(&backward(
        "(INSTANCE alu
(NET
(clk (T0 100) (T1 100) (TC 50))
(rst (T0 180) (T1 20) (TC 2))
(in1 (T0 60) (T1 140) (TC 22))
(in2 (T0 80) (T1 120) (TC 12))
(out (T0 120) (T1 60) (TX 20) (TC 10))
))",
    ));
    let t = top(&s);
    assert_eq!(&*t.path, "alu");
    let names: Vec<&str> = t.nets.iter().map(|n| &*n.name).collect();
    assert_eq!(names, ["clk", "rst", "in1", "in2", "out"]);
    let out = &t.nets[4].activity;
    assert_eq!(
        (out.t0(), out.t1(), out.tx(), out.tc(), out.tz(), out.ig()),
        (Some(120.0), Some(60.0), Some(20.0), Some(10.0), None, None)
    );
    let clk = &t.nets[0].activity;
    assert_eq!(
        (clk.t0(), clk.t1(), clk.tc()),
        (Some(100.0), Some(100.0), Some(50.0))
    );
}

#[test]
fn all_simple_attributes_and_number_forms() {
    let (s, _) = ok(&backward(
        "(INSTANCE top (NET (n (T0 12) (T1 012) (TX 1200) (TZ .7) (TB 0.3) (TC 2.4e2) (TG 5.3e-1) (IG 1) (IK 3.4))))",
    ));
    let a = &top(&s).nets[0].activity;
    let got: Vec<(Attr, f64)> = a.iter().collect();
    assert_eq!(
        got,
        [
            (Attr::T0, 12.0),
            (Attr::T1, 12.0),
            (Attr::Tx, 1200.0),
            (Attr::Tz, 0.7),
            (Attr::Tb, 0.3),
            (Attr::Tc, 240.0),
            (Attr::Tg, 0.53),
            (Attr::Ig, 1.0),
            (Attr::Ik, 3.4),
        ]
    );
}

#[test]
fn several_net_constructs_and_nested_instances_keep_file_order() {
    let (s, _) = ok(&backward(
        r#"(INSTANCE "alu_design" top
  (NET (a (T0 1)))
  (NET (b (T0 2)) (c (T0 3)))
  (INSTANCE u0 (NET (x (T1 4))))
  (INSTANCE u1 (INSTANCE deep (NET (y (T1 5)))))
)
(INSTANCE other (NET (z (TC 6))))"#,
    ));
    let Content::Backward(tops) = &s.content else {
        panic!()
    };
    assert_eq!(tops.len(), 2);
    let t = &tops[0];
    assert_eq!(t.cell.as_deref(), Some("alu_design"));
    assert_eq!(t.virtual_type, None);
    assert_eq!(
        t.nets.iter().map(|n| &*n.name).collect::<Vec<_>>(),
        ["a", "b", "c"]
    );
    assert_eq!(t.children.len(), 2);
    assert_eq!(&*t.children[1].children[0].path, "deep");
    assert_eq!(&*tops[1].path, "other");
    let st = s.stats();
    assert_eq!((st.instances, st.nets, st.ports), (5, 6, 0));
}

#[test]
fn port_specification_of_the_annex_example() {
    // I.3.10.3. The Y port uses the form of the example, `(IOPATH B) (TC 2)`.
    let (s, notes) = ok(&backward(
        "(INSTANCE and2 (PORT
(A (T0 8) (T1 7)
(COND B (RISE) (TC 1)
COND B (FALL) (TC 2)
COND_DEFAULT (TC 1)))
(B (T0 9) (T1 6)
(COND A (RISE) (TC 2)
COND A (FALL) (TC 1)
COND_DEFAULT (TC 3)))
(Y (T0 10) (T1 5)
(COND A (RISE) (IOPATH B) (TC 2)
COND A (FALL) (IOPATH B) (TC 1)
COND B (RISE) (IOPATH A) (TC 1)
COND B (FALL) (IOPATH A) (TC 2)
COND_DEFAULT (TC 0)))
))",
    ));
    let t = top(&s);
    assert_eq!(t.ports.len(), 3);
    let a = &t.ports[0];
    assert_eq!((a.activity.t0(), a.activity.t1()), (Some(8.0), Some(7.0)));
    let c = &a.cond[0];
    assert_eq!(c.items.len(), 2);
    assert_eq!(c.items[0].cond, port("B"));
    assert_eq!(c.items[0].edge, Some(Edge::Rise));
    assert_eq!(
        c.items[0].body,
        Body::Simple(Toggle {
            attr: Attr::Tc,
            value: 1.0
        })
    );
    assert_eq!(c.items[1].edge, Some(Edge::Fall));
    assert_eq!(c.defaults.len(), 1);
    assert_eq!(c.defaults[0].edge, None);
    assert!(!c.has_paths());
    let y = &t.ports[2].cond[0];
    assert!(y.has_paths());
    let Body::Path(p) = &y.items[2].body else {
        panic!("{:?}", y.items[2])
    };
    assert_eq!(p.items.len(), 1);
    assert_eq!(p.items[0].ports, ["A".into()]);
    assert_eq!(p.items[0].toggle.value, 1.0);
    // The note counts the four items in the form of the example.
    assert_eq!(codes(&notes).iter().filter(|c| **c == "SAF0123").count(), 1);
    let n = notes
        .iter()
        .find(|n| n.code().as_str() == "SAF0123")
        .unwrap();
    assert_eq!(n.severity(), Severity::Note);
    assert!(n.message.contains("4 times"), "{}", n.message);
}

#[test]
fn state_dependent_toggle_attributes_of_the_annex_example() {
    // I.3.7: the toggle count of 50.
    let (s, _) = ok(&backward(
        "(INSTANCE c (PORT (Y
(COND A (RISE) (TC 20)
COND A (FALL) (TC 15)
COND B (RISE) (TC 5)
COND B (FALL) (TC 10)))))",
    ));
    let c = &top(&s).ports[0].cond[0];
    let tcs: Vec<f64> = c
        .items
        .iter()
        .map(|i| match &i.body {
            Body::Simple(t) => t.value,
            Body::Path(_) => panic!(),
        })
        .collect();
    assert_eq!(tcs, [20.0, 15.0, 5.0, 10.0]);
    assert_eq!(tcs.iter().sum::<f64>(), 50.0);
    assert_eq!(c.defaults.len(), 0);
    assert_eq!(s.stats().cond_toggle_groups, 1);
}

#[test]
fn path_dependent_toggle_attributes_of_the_annex_example() {
    // I.3.8: 35 toggle edges, 10 by A, 20 by B and 5 by C or D; and a default.
    let (s, _) = ok(&backward(
        "(INSTANCE c (PORT (Y (IOPATH A (TC 10) IOPATH B (TC 20) IOPATH C D (TC 5) IOPATH_DEFAULT (TC 2)))))",
    ));
    let p = &top(&s).ports[0].paths[0];
    assert_eq!(p.items.len(), 3);
    assert_eq!(p.items[2].ports, ["C".into(), "D".into()]);
    assert_eq!(p.items[2].toggle.value, 5.0);
    assert_eq!(p.default.map(|t| t.value), Some(2.0));
    assert_eq!(s.stats().path_groups, 1);
}

#[test]
fn sdpd_toggle_attributes_of_the_annex_example() {
    // I.3.9, with two COND_DEFAULT items that have different edges.
    let (s, notes) = ok(&backward(
        "(INSTANCE c (PORT (Y
(COND A (RISE) (IOPATH B (TC 1))
COND A (FALL) (IOPATH B (TC 2))
COND B (RISE) (IOPATH A (TC 1))
COND B (FALL) (IOPATH A (TC 0))
COND_DEFAULT (RISE) (IOPATH A (TC 1)
IOPATH B (TC 0))
COND_DEFAULT (FALL) (IOPATH A (TC 0)
IOPATH B (TC 1))))))",
    ));
    let c = &top(&s).ports[0].cond[0];
    assert_eq!(c.items.len(), 4);
    assert_eq!(c.defaults.len(), 2);
    assert_eq!(c.defaults[0].edge, Some(Edge::Rise));
    assert_eq!(c.defaults[1].edge, Some(Edge::Fall));
    let Body::Path(p) = &c.defaults[0].body else {
        panic!()
    };
    assert_eq!(p.items.len(), 2);
    assert!(c.has_paths());
    assert!(
        !codes(&notes).contains(&"SAF0123"),
        "the grammar form gives no note"
    );
}

#[test]
fn leakage_with_the_conditions_of_the_annex_example() {
    // The grammar of I.3.6 and I.3.10.4: one group with items and COND_DEFAULT.
    let (s, _) = ok(&backward(
        "(INSTANCE c (LEAKAGE
(COND (A * B) (T1 5) (T0 10)
COND (A | B) (T1 6) (T0 9)
COND_DEFAULT (T1 4) (T0 11))
(COND B (T1 1))))",
    ));
    let l = &top(&s).leakage;
    assert_eq!(l.len(), 2);
    assert_eq!(l[0].items.len(), 2);
    assert_eq!(l[0].items[0].cond, and(port("A"), port("B")));
    assert_eq!(
        (l[0].items[0].t1, l[0].items[0].t0),
        (Some(5.0), Some(10.0))
    );
    assert_eq!(l[0].default, Some((Some(4.0), Some(11.0))));
    assert_eq!(l[1].items[0].t0, None);
    assert_eq!(l[1].default, None);
    assert_eq!(s.stats().leakage_specs, 2);
}

#[test]
fn state_timing_example_of_i3_6() {
    let (s, _) = ok(&backward(
        "(INSTANCE c (LEAKAGE (COND (A * B * Y) (T1 1) (T0 8)
COND (!A * B * Y) (T1 1) (T0 8)
COND (A * !(B * C)) (T1 2) (T0 7)
COND B (T1 1) (T0 8)
COND C (T1 1) (T0 8)
COND_DEFAULT (T1 3) (T0 6))))",
    ));
    let l = &top(&s).leakage[0];
    assert_eq!(l.items.len(), 5);
    assert_eq!(
        l.items[2].cond,
        and(port("A"), Expr::Not(Box::new(and(port("B"), port("C")))))
    );
    assert_eq!(l.default, Some((Some(3.0), Some(6.0))));
}

#[test]
fn operator_precedence_is_not_and_xor_or() {
    // `!` over `*` over `^` over `|`.
    let (s, _) = ok(&backward(
        "(INSTANCE c (LEAKAGE (COND !A * B ^ C | D (T1 1))))",
    ));
    let e = &top(&s).leakage[0].items[0].cond;
    let expect = Expr::Or(vec![
        Expr::Xor(vec![
            and(Expr::Not(Box::new(port("A"))), port("B")),
            port("C"),
        ]),
        port("D"),
    ]);
    assert_eq!(e, &expect);
}

#[test]
fn a_chain_of_one_operator_is_one_node_and_a_parenthesis_is_a_node_of_its_own() {
    let cond = |c: &str| {
        let (s, _) = ok(&backward(&format!(
            "(INSTANCE c (LEAKAGE (COND {c} (T1 1))))"
        )));
        top(&s).leakage[0].items[0].cond.clone()
    };
    assert_eq!(
        cond("A * B * C"),
        Expr::And(vec![port("A"), port("B"), port("C")])
    );
    assert_eq!(
        cond("A | B | C"),
        Expr::Or(vec![port("A"), port("B"), port("C")])
    );
    assert_eq!(
        cond("A ^ B ^ C"),
        Expr::Xor(vec![port("A"), port("B"), port("C")])
    );
    assert_eq!(
        cond("(A * B) * C"),
        Expr::And(vec![and(port("A"), port("B")), port("C")])
    );
    assert_eq!(cond("A"), port("A"));
}

#[test]
fn virtual_instance_of_the_annex_example() {
    let (s, _) = ok(&backward(
        "(VIRTUAL_INSTANCE \"sequential\" A_reg
(PORT
(Q (T0 220) (T1 370) (TC 122))
)
)",
    ));
    let t = top(&s);
    assert_eq!(t.virtual_type.as_deref(), Some("sequential"));
    assert_eq!(&*t.path, "A_reg");
    assert_eq!(t.ports[0].activity.tc(), Some(122.0));
    let st = s.stats();
    assert_eq!((st.instances, st.virtual_instances, st.ports), (0, 1, 1));
}

#[test]
fn library_forward_file_of_the_annex_examples() {
    let (s, notes) = ok(&library(
        r#"(LIBRARY "mylib" "/libs/mylib"
(MODULE AND2
(PORT
(A
(COND B RISE_FALL
COND_DEFAULT))
(B
(COND A RISE_FALL
COND_DEFAULT))
(Y
(COND A RISE_FALL (IOPATH B)
COND B RISE_FALL (IOPATH A)
COND_DEFAULT))
)
(LEAKAGE
(COND (A * B)
COND (A | B)
COND_DEFAULT)
)
)
(MODULE OR2 (PORT Y (IOPATH A IOPATH B IOPATH C D IOPATH_DEFAULT))
(PORT Z (COND A RISE_FALL (IOPATH B) COND_DEFAULT RISE_FALL (IOPATH A IOPATH B IOPATH_DEFAULT))))
)"#,
    ));
    assert_eq!(s.kind, Kind::LibraryForward);
    assert_eq!(s.header.lib_marker.as_deref(), Some("lib"));
    assert_eq!(s.header.design, None);
    let Content::Library(libs) = &s.content else {
        panic!()
    };
    assert_eq!(libs.len(), 1);
    assert_eq!(&*libs[0].name, "mylib");
    assert_eq!(libs[0].dir.as_deref(), Some("/libs/mylib"));
    let and2 = &libs[0].modules[0];
    assert_eq!(and2.ports.len(), 3);
    let PortDirective::Cond(c) = &and2.ports[2].directives[0] else {
        panic!()
    };
    assert_eq!(c.items.len(), 2);
    assert!(c.items[0].rise_fall);
    assert_eq!(c.items[0].paths.as_ref().unwrap().items, [vec!["B".into()]]);
    assert!(
        c.default
            .as_ref()
            .is_some_and(|d| !d.rise_fall && d.paths.is_none())
    );
    assert_eq!(and2.leakage.len(), 1);
    assert_eq!(and2.leakage[0].conds.len(), 2);
    assert!(and2.leakage[0].default);
    let or2 = &libs[0].modules[1];
    assert_eq!(or2.ports.len(), 2);
    assert_eq!(&*or2.ports[0].name, "Y");
    let PortDirective::Path(p) = &or2.ports[0].directives[0] else {
        panic!()
    };
    assert_eq!(p.items.len(), 3);
    assert_eq!(p.items[2], ["C".into(), "D".into()]);
    assert!(p.default);
    let PortDirective::Cond(z) = &or2.ports[1].directives[0] else {
        panic!()
    };
    let d = z.default.as_ref().unwrap();
    assert!(d.rise_fall);
    assert!(d.paths.as_ref().unwrap().default);
    // The header has no TIMESCALE and no DURATION; the default of a backward file is not used,
    // and the model has no time scale.
    assert!(!codes(&notes).contains(&"SAF0120"), "{notes:?}");
    assert_eq!(s.header.timescale, None);
    // The AND2 module is written in the list form of the example.
    assert_eq!(codes(&notes), ["SAF0119", "SAF0130"]);
    let st = s.stats();
    assert_eq!((st.libraries, st.modules), (1, 2));
}

#[test]
fn rtl_forward_file_with_port_and_net_mappings() {
    let (s, notes) = ok(&rtl(r#"(INSTANCE "alu_design" alu
(PORT (a_in a_in) (clk clk_buf "sequential"))
(NET (acc_q acc_reg/Q) (carry c_reg\[0\]/Q))
(INSTANCE u_add
(NET (sum sum_q))
)
)"#));
    assert_eq!(s.kind, Kind::RtlForward);
    // A forward file has no time scale and no duration.
    assert_eq!((s.header.timescale, s.header.duration), (None, None));
    // `acc_reg/Q` is a hierarchical name; every segment is an identifier.
    assert!(notes.is_empty(), "{notes:?}");
    let Content::Rtl(top) = &s.content else {
        panic!()
    };
    let a = &top[0];
    assert_eq!(a.design.as_deref(), Some("alu_design"));
    assert_eq!(&*a.name, "alu");
    assert_eq!(a.ports.len(), 2);
    assert_eq!(&*a.ports[1].mapped_name, "clk_buf");
    assert_eq!(a.ports[1].virtual_type.as_deref(), Some("sequential"));
    assert_eq!(a.ports[0].virtual_type, None);
    assert_eq!(&*a.nets[1].mapped_name, "c_reg\\[0\\]/Q");
    assert_eq!(&*a.children[0].nets[0].rtl_name, "sum");
    let st = s.stats();
    assert_eq!(
        (st.rtl_instances, st.port_mappings, st.net_mappings),
        (2, 2, 3)
    );
}

#[test]
fn absent_items_and_defaults_are_noted_with_their_codes() {
    let (s, notes) =
        ok("(SAIFILE (SAIFVERSION \"2.0\") (DIRECTION \"backward\") (DURATION 7)\n(INSTANCE t))");
    assert_eq!(s.header.divider, '.');
    assert_eq!(s.header.timescale, Some(Timescale::DEFAULT));
    let c = codes(&notes);
    assert_eq!(c, ["SAF0120", "SAF0119"]);
    assert!(
        notes[1]
            .message
            .contains("DESIGN, DATE, VENDOR, PROGRAM_NAME, PROGRAM_VERSION")
    );
    assert!(
        notes[0].message.contains("DIVIDER `.` and TIMESCALE 1 ns"),
        "{}",
        notes[0].message
    );
    assert!(notes.iter().all(|n| n.severity() == Severity::Note));
    // Empty values give the same defaults as absent items.
    let (s, notes) = ok(&backward("")
        .replace("(DIVIDER /)", "(DIVIDER)")
        .replace("(TIMESCALE 1 ns)", "(TIMESCALE)"));
    assert_eq!(s.header.divider, '.');
    assert_eq!(codes(&notes), ["SAF0120"]);
}

#[test]
fn version_other_than_2_0_is_noted_and_read() {
    let (s, notes) = ok(&backward("").replace("\"2.0\"", "\"3.1\""));
    assert_eq!(s.header.version, "3.1");
    assert_eq!(codes(&notes), ["SAF0121"]);
    assert!(notes[0].message.contains("3.1"));
}

#[test]
fn timescale_without_a_space_is_split_and_noted() {
    let (s, notes) = ok(&backward("").replace("(TIMESCALE 1 ns)", "(TIMESCALE 10ps)"));
    let ts = s.header.timescale.unwrap();
    assert_eq!((ts.factor, ts.unit), (10, TimeUnit::Ps));
    assert_eq!(codes(&notes), ["SAF0122"]);
}

#[test]
fn comments_are_skipped_wherever_white_space_is_allowed() {
    let text = backward(
        "// one line\n(INSTANCE /* inline */ top // tail\n(NET (n /* c */ (T0 1) // c\n (T1 2))))",
    );
    let (s, _) = ok(&text);
    assert_eq!(top(&s).nets[0].activity.t1(), Some(2.0));
}

#[test]
fn names_twice_in_one_list_are_a_warning_and_both_are_kept() {
    let (s, notes) = ok(&backward(
        "(INSTANCE top (NET (a (T0 1)) (b (T0 1)) (a (T0 2))) (PORT (p (T0 1)) (p (T0 2)) (q (T0 1))))
(INSTANCE other (NET (a (T0 1))))",
    ));
    assert_eq!(top(&s).nets.len(), 3);
    let w: Vec<_> = notes
        .iter()
        .filter(|n| n.code().as_str() == "SAF0118")
        .collect();
    assert_eq!(w.len(), 1);
    assert_eq!(w[0].severity(), Severity::Warning);
    assert!(
        w[0].message.contains("2 names occur more than once"),
        "{}",
        w[0].message
    );
    assert!(w[0].message.contains("`a` in `top`"), "{}", w[0].message);
    assert!(w[0].message.contains("`p` in `top`"), "{}", w[0].message);
}

#[test]
fn names_are_the_same_identifier_when_their_escapes_are_removed() {
    // `a\[3\]` and `a[3]` are one identifier (I.2.9), and so are `ab` and `a\b`.
    let (s, notes) = ok(&backward(
        "(INSTANCE top (NET (a\\[3\\] (T0 1)) (x (T0 1)) (a[3] (T0 2)) (ab (T0 1)) (a\\b (T0 1)) (ab (T0 3))))",
    ));
    assert_eq!(top(&s).nets.len(), 6);
    let w: Vec<_> = notes
        .iter()
        .filter(|n| n.code().as_str() == "SAF0118")
        .collect();
    assert_eq!(w.len(), 1);
    assert!(
        w[0].message.contains("2 names occur more than once"),
        "{}",
        w[0].message
    );
    assert!(
        w[0].message.contains("`a[3]` in `top`") || w[0].message.contains("`a\\[3\\]` in `top`"),
        "{}",
        w[0].message
    );
    // A name three times is one name, and the message does not say "twice".
    let (_, notes) = ok(&backward(
        "(INSTANCE top (NET (a (T0 1)) (a (T0 2)) (a (T0 3))))",
    ));
    let w = notes
        .iter()
        .find(|n| n.code().as_str() == "SAF0118")
        .unwrap();
    assert!(
        w.message.contains("1 name occurs more than once"),
        "{}",
        w.message
    );
    // Different names stay different.
    let (_, notes) = ok(&backward(
        "(INSTANCE top (NET (a (T0 1)) (b (T0 1)) (A (T0 1))))",
    ));
    assert_eq!(codes(&notes).iter().filter(|c| **c == "SAF0118").count(), 0);
}

#[test]
fn an_empty_body_and_an_empty_file_body_read() {
    let (s, _) = ok(&backward(""));
    assert_eq!(s.stats(), sc_saif::Stats::default());
    let (s, _) = ok(&library(""));
    assert_eq!(s.content, Content::Library(vec![]));
    let (s, _) = ok(&rtl(""));
    assert_eq!(s.content, Content::Rtl(vec![]));
}

#[test]
fn stats_name_every_count() {
    let (s, _) = ok(&backward(
        "(INSTANCE t (NET (a (T0 1) (TC 2) (IG 3))) (PORT (p (T1 1) (COND B (TC 1)) (IOPATH A (TC 1)))))",
    ));
    let named: std::collections::BTreeMap<_, _> = s.stats().named().into_iter().collect();
    assert_eq!(named["INSTANCE"], 1);
    assert_eq!(named["net entry"], 1);
    assert_eq!(named["port entry"], 1);
    assert_eq!(named["T0"], 1);
    assert_eq!(named["T1"], 1);
    assert_eq!(named["TC"], 1);
    assert_eq!(named["IG"], 1);
    assert_eq!(named["TX"], 0);
    assert_eq!(named["COND group"], 1);
    assert_eq!(named["IOPATH group"], 1);
}

#[test]
fn the_lists_of_an_instance_keep_no_spare_capacity() {
    // 1025 entries: a list that only doubles would hold 2048 slots.
    let nets: String = (0..1025).map(|i| format!("(n{i} (T0 1))")).collect();
    let ports: String = (0..1025).map(|i| format!("(p{i} (T0 1))")).collect();
    let kids: String = (0..1025).map(|i| format!("(INSTANCE c{i})")).collect();
    let (s, _) = ok(&backward(&format!(
        "(INSTANCE t (NET {nets}) (PORT {ports}) {kids})"
    )));
    let t = top(&s);
    assert_eq!(
        (t.nets.len(), t.ports.len(), t.children.len()),
        (1025, 1025, 1025)
    );
    assert_eq!(t.nets.capacity(), t.nets.len());
    assert_eq!(t.ports.capacity(), t.ports.len());
    assert_eq!(t.children.capacity(), t.children.len());
    // Leakage: one list entry per `LEAKAGE` construct.
    let leaks: String = (0..1025)
        .map(|i| format!("(LEAKAGE (COND a{i} (T1 1)))"))
        .collect();
    let (s, _) = ok(&backward(&format!("(INSTANCE t {leaks})")));
    assert_eq!(top(&s).leakage.len(), 1025);
    assert_eq!(top(&s).leakage.capacity(), 1025);
    // The RTL instance and the library.
    let maps: String = (0..1025).map(|i| format!("(x{i} y{i})")).collect();
    let kids: String = (0..1025).map(|i| format!("(INSTANCE c{i})")).collect();
    let (s, _) = ok(&rtl(&format!(
        "(INSTANCE a (PORT {maps}) (NET {maps}) {kids})"
    )));
    let Content::Rtl(v) = &s.content else {
        panic!("not an RTL file")
    };
    assert_eq!(v[0].ports.capacity(), 1025);
    assert_eq!(v[0].nets.capacity(), 1025);
    assert_eq!(v[0].children.capacity(), 1025);
    let mods: String = (0..1025).map(|i| format!("(MODULE m{i})")).collect();
    let (s, _) = ok(&library(&format!("(LIBRARY \"l\" {mods})")));
    let Content::Library(l) = &s.content else {
        panic!("not a library file")
    };
    assert_eq!(l[0].modules.len(), 1025);
    assert_eq!(l[0].modules.capacity(), 1025);
    let ports: String = (0..1025).map(|i| format!("(PORT p{i})")).collect();
    let leaks: String = (0..1025).map(|i| format!("(COND a{i})")).collect();
    let (s, _) = ok(&library(&format!("(LIBRARY \"l\" (MODULE m {ports}))")));
    let Content::Library(l) = &s.content else {
        panic!("not a library file")
    };
    assert_eq!(l[0].modules[0].ports.capacity(), 1025);
    let (s, _) = ok(&library(&format!(
        "(LIBRARY \"l\" (MODULE m (LEAKAGE {leaks})))"
    )));
    let Content::Library(l) = &s.content else {
        panic!("not a library file")
    };
    assert_eq!(l[0].modules[0].leakage.len(), 1025);
    assert_eq!(l[0].modules[0].leakage.capacity(), 1025);
}
