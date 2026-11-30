//! The `SCANCHAINS` section of the DEF reader: the reference examples, the construct table and
//! the errors. The writer and its round trip are tested in `src/def/write.rs`, which has the
//! design builders.
#![allow(clippy::unwrap_used, reason = "test code")]

use sc_api::coverage::Support;
use sc_api::diag::{Diagnostic, Severity};
use sc_def::codes::{DEF0003, DEF0005, DEF0007, DEF0008, DEF0012, DEF0017, DEF0018};
use sc_def::{self as def, DefScanChain, ScanChains, ScanItem};

const HEAD: &str = "VERSION 5.8 ;\nDIVIDERCHAR \"/\" ;\nBUSBITCHARS \"[]\" ;\nDESIGN top ;\nUNITS DISTANCE MICRONS 1000 ;\n";

fn file(body: &str) -> String {
    format!("{HEAD}{body}END DESIGN\n")
}

fn read_ok(src: &str) -> (def::Def, Vec<Diagnostic>) {
    def::read(src.as_bytes(), "t.def").unwrap_or_else(|d| panic!("{d:#?}"))
}

fn read_err(src: &str) -> Vec<Diagnostic> {
    match def::read(src.as_bytes(), "t.def") {
        Ok((_, d)) => panic!("expected errors, got {d:#?}"),
        Err(d) => d,
    }
}

fn chains(src: &str) -> Vec<DefScanChain> {
    read_ok(src).0.scan_chains.unwrap().chains
}

fn item(comp: &str, i: Option<&str>, o: Option<&str>, bits: Option<u32>) -> ScanItem {
    ScanItem {
        comp: comp.into(),
        in_pin: i.map(Into::into),
        out_pin: o.map(Into::into),
        bits,
    }
}

#[allow(clippy::unnecessary_wraps, reason = "reads like the model fields")]
fn some(s: &str) -> Option<String> {
    Some(s.to_owned())
}

#[test]
fn the_reference_example_reads() {
    let (d, diags) = read_ok(sc_testdata::SCANCHAINS_58_DEF);
    assert!(
        diags.iter().all(|x| x.severity() != Severity::Error),
        "{diags:#?}"
    );
    // Nothing of the section is ignored or unknown.
    assert!(
        !diags
            .iter()
            .any(|x| x.code() == DEF0003 || x.code() == DEF0007),
        "{diags:#?}"
    );
    let ScanChains { chains } = d.scan_chains.unwrap();
    let names: Vec<_> = chains.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(
        names,
        [
            "chain1_clock1",
            "chain2_clock2",
            "chain3_clock2",
            "chain4_clock3",
            "S1",
            "SC"
        ]
    );
    // Example 8-26: partitions, MAXBITS, START with and without a pin, BITS.
    let c1 = &chains[0];
    assert_eq!(c1.partition, Some(("clock1".into(), None)));
    assert_eq!(c1.start, ("block1/bsr_reg_0".into(), some("Q")));
    assert_eq!(
        c1.floating[1],
        item("block1/start_reset_dd_reg", Some("SD"), Some("QZ"), None)
    );
    assert_eq!(c1.stop, ("block1/start_reset_d_reg".into(), some("SD")));
    assert!(c1.ordered.is_empty() && c1.common.is_none());
    let c2 = &chains[1];
    assert_eq!(c2.partition, Some(("clock2".into(), Some(1000))));
    assert_eq!(c2.start, ("block1/current_state_reg_0_QZ".into(), None));
    assert_eq!(
        c2.floating[2],
        item("block1/port3_intfc", Some("SD"), Some("MSB"), Some(4))
    );
    assert_eq!(c2.ordered.len(), 2);
    assert_eq!(
        c2.ordered[0],
        [
            item("block1/mux1", Some("A"), Some("X"), Some(0)),
            item("block1/ff1", Some("SD"), Some("Q"), None),
        ]
    );
    assert_eq!(chains[2].partition, Some(("clock2".into(), Some(1200))));
    let c4 = &chains[3];
    assert_eq!(
        c4.floating,
        [
            item("block1/dp1_timers", None, None, None),
            item("block1/bus8", None, None, Some(8)),
        ]
    );
    assert_eq!(c4.ordered[0].len(), 3);
    // Example 8-27: START and STOP on components, one floating list, two ordered lists.
    let s1 = &chains[4];
    assert_eq!(s1.partition, None);
    assert_eq!(s1.start, ("SIPAD".into(), some("OUT")));
    assert_eq!(s1.floating.len(), 4);
    assert_eq!(s1.ordered.len(), 2);
    assert_eq!(s1.ordered[1][1], item("B2", Some("SI"), Some("SO"), None));
    assert_eq!(s1.stop, ("SOPAD".into(), some("IN")));
    // The synthesis example: common pins, START on an I/O pin.
    let sc = &chains[5];
    assert_eq!(sc.common, Some((some("SI"), some("SO"))));
    assert_eq!(sc.start, ("PIN".into(), some("scan_in")));
    assert_eq!(
        sc.floating,
        [
            item("C1", None, None, None),
            item("C2", None, None, None),
            item("C3", None, None, None),
        ]
    );
    assert_eq!(
        sc.ordered,
        [[
            item("C4", None, None, None),
            item("B1", Some("A"), Some("Q"), None)
        ]]
    );
    assert_eq!(sc.stop, ("SOUT".into(), some("A")));
}

#[test]
fn every_scanchains_construct_is_supported() {
    let rows: Vec<_> = def::CONSTRUCTS
        .iter()
        .filter(|c| c.context == "SCANCHAINS")
        .collect();
    let names: Vec<_> = rows.iter().map(|c| c.name).collect();
    // The whole syntax of the 5.8 reference, and the two additions of 6.0.
    for want in [
        "PARTITION",
        "MAXBITS",
        "COMMONSCANPINS",
        "START",
        "FLOATING",
        "ORDERED",
        "STOP",
        "IN",
        "OUT",
        "BITS",
        "PIN",
        "PROPERTY",
        "NAME",
    ] {
        assert!(names.contains(&want), "{want} has no row: {names:?}");
    }
    for r in &rows {
        // The 6.0 additions drop their text with a note; every construct of 5.8 is read.
        let added_in_6_0 = def::introduced("SCANCHAINS", r.name).is_some();
        let want = if added_in_6_0 {
            Support::Ignored
        } else {
            Support::Supported
        };
        assert_eq!(r.support, want, "{}", r.name);
    }
    let top = def::CONSTRUCTS
        .iter()
        .find(|c| c.context == "top" && c.name == "SCANCHAINS")
        .unwrap();
    assert_eq!(top.support, Support::Supported);
    // The two 6.0 rows are the only ones that are not supported, and the reader notes them.
    let src = "VERSION 6.0 ;\nDESIGN t ;\nUNITS DISTANCE MICRONS 1000 ;\nSCANCHAINS 1 ;\n - c + PROPERTY p 1 + START PIN a + ORDERED + NAME o + PROPERTY q \"x\" u1 u2 + STOP PIN b ;\nEND SCANCHAINS\nEND DESIGN\n";
    let (d, diags) = read_ok(src);
    let c = &d.scan_chains.unwrap().chains[0];
    assert_eq!(
        c.ordered,
        [[item("u1", None, None, None), item("u2", None, None, None)]]
    );
    let mut noted: Vec<_> = diags
        .iter()
        .filter(|x| x.code() == DEF0003)
        .map(|x| {
            (
                x.payload["construct"].as_str().unwrap().to_owned(),
                x.payload["count"].as_u64().unwrap(),
            )
        })
        .collect();
    noted.sort();
    assert_eq!(noted, [("NAME".to_owned(), 1), ("PROPERTY".to_owned(), 2)]);
    // Declared as 5.8, they are warned.
    let older = src.replacen("VERSION 6.0", "VERSION 5.8", 1);
    let (_, diags) = read_ok(&older);
    assert_eq!(diags.iter().filter(|x| x.code() == DEF0008).count(), 2);
}

#[test]
fn an_unknown_scanchains_keyword_is_an_error() {
    let src = file(
        "SCANCHAINS 2 ;\n - a + START PIN x + SHUFFLE 3 + STOP PIN y ;\n - b + START PIN x + STOP PIN y ;\nEND SCANCHAINS\n",
    );
    let e = read_err(&src);
    assert_eq!(e.len(), 1, "{e:#?}");
    assert_eq!(e[0].code(), DEF0017);
    assert_eq!(e[0].severity(), Severity::Error);
    assert!(
        e[0].message
            .contains("unknown keyword `SHUFFLE` in `SCANCHAINS`"),
        "{}",
        e[0].message
    );
    // The same inside the parentheses of an element.
    let src = file(
        "SCANCHAINS 1 ;\n - a + START PIN x + FLOATING u1 ( SCAN d ) + STOP PIN y ;\nEND SCANCHAINS\n",
    );
    let e = read_err(&src);
    assert_eq!(e[0].code(), DEF0017);
    assert!(e[0].message.contains("`SCAN`"), "{}", e[0].message);
    // A keyword of the section that cannot stand there is a plain syntax error.
    let src =
        file("SCANCHAINS 1 ;\n - a + START PIN x + MAXBITS 4 + STOP PIN y ;\nEND SCANCHAINS\n");
    let e = read_err(&src);
    assert_eq!(e[0].code(), DEF0005);
    assert!(
        e[0].message.contains("`MAXBITS` does not start"),
        "{}",
        e[0].message
    );
}

#[test]
fn malformed_chains_are_errors() {
    for (body, code, want) in [
        (
            " - a + STOP PIN y ;",
            DEF0005,
            "scan chain `a` has no `+ START`",
        ),
        (
            " - a + START PIN x ;",
            DEF0005,
            "scan chain `a` has no `+ STOP`",
        ),
        (
            " - a + START PIN x + START PIN z + STOP PIN y ;",
            DEF0012,
            "`START` is given twice",
        ),
        (
            " - a + START PIN x + FLOATING u1 + FLOATING u2 + STOP PIN y ;",
            DEF0012,
            "`FLOATING` is given twice",
        ),
        (
            " - a + START PIN x + FLOATING u1 ( IN a ) ( IN b ) + STOP PIN y ;",
            DEF0012,
            "`IN` is given twice",
        ),
        (
            " - a + START PIN x + FLOATING + STOP PIN y ;",
            DEF0005,
            "`FLOATING` needs at least one component",
        ),
        (
            " - a + START PIN x + FLOATING u1 ( BITS x ) + STOP PIN y ;",
            DEF0005,
            "BITS must be a non-negative integer",
        ),
        (
            " - a + START PIN x + FLOATING u1 ( BITS 1 + STOP PIN y ;",
            DEF0005,
            "expected `)`",
        ),
        (
            " - a + START PIN x + PARTITION p MAXBITS + STOP PIN y ;",
            DEF0005,
            "MAXBITS must be a non-negative integer",
        ),
        (
            " - a + START PIN x + COMMONSCANPINS ( BITS 2 ) + STOP PIN y ;",
            DEF0005,
            "`BITS` cannot stand in parentheses here",
        ),
        (
            " - a + START PIN x + NAME n + STOP PIN y ;",
            DEF0005,
            "`NAME` belongs to an `ORDERED` list",
        ),
        (
            " - a + START PIN x u 3 + STOP PIN y ;",
            DEF0005,
            "expected `+`, found `u`",
        ),
        (
            " - a + START PIN x + STOP PIN y ;\n - a + START PIN x + STOP PIN y ;",
            DEF0018,
            "scan chain `a` is given twice",
        ),
    ] {
        let src = file(&format!("SCANCHAINS 1 ;\n{body}\nEND SCANCHAINS\n"));
        let e = read_err(&src);
        let hits: Vec<_> = e.iter().filter(|x| x.code() == code).collect();
        assert_eq!(hits.len(), 1, "{body}: {e:#?}");
        assert!(
            hits[0].message.contains(want),
            "{body}: {}",
            hits[0].message
        );
        assert_eq!(hits[0].severity(), Severity::Error);
    }
}

#[test]
fn a_file_without_the_section_has_no_scan_chains() {
    let (d, _) = read_ok(&file(""));
    assert_eq!(d.scan_chains, None);
    // An empty section is a section.
    let (d, _) = read_ok(&file("SCANCHAINS 0 ;\nEND SCANCHAINS\n"));
    assert_eq!(d.scan_chains, Some(ScanChains::default()));
}

#[test]
fn a_declared_count_that_differs_is_a_warning_and_does_not_size_anything() {
    let src =
        file("SCANCHAINS 999999999999 ;\n - a + START PIN x + STOP PIN y ;\nEND SCANCHAINS\n");
    let (d, diags) = read_ok(&src);
    assert_eq!(d.scan_chains.unwrap().chains.len(), 1);
    let w: Vec<_> = diags.iter().filter(|x| x.code() == DEF0007).collect();
    assert_eq!(w.len(), 1, "{diags:#?}");
    assert!(
        w[0].message
            .contains("declares 999999999999 entries but has 1")
    );
}

#[test]
fn a_cut_reference_file_never_panics() {
    // Every prefix of the reference file reads to a result and does not panic.
    let src = sc_testdata::SCANCHAINS_58_DEF;
    for end in 0..=src.len() {
        let _ = def::read(&src.as_bytes()[..end], "t.def");
    }
}

#[test]
fn read_chains_have_the_names_of_their_entries() {
    // Escapes are removed from names; pins and components keep their text otherwise.
    let c = chains(&file(
        "SCANCHAINS 1 ;\n - c\\[0\\] + START PIN a + FLOATING u\\[1\\] ( IN D\\[0\\] ) + STOP PIN b ;\nEND SCANCHAINS\n",
    ));
    assert_eq!(c[0].name, "c[0]");
    assert_eq!(c[0].floating[0], item("u[1]", Some("D[0]"), None, None));
}

#[test]
fn glued_parentheses_read_as_the_manual_writes_them() {
    // The manual writes `(IN SI) (OUT SO)` in its synthesis example; the file keeps its text.
    let glued = chains(&file(
        "SCANCHAINS 1 ;\n - a + COMMONSCANPINS (IN SI) (OUT SO) + START PIN x + FLOATING C1 (IN D) (OUT Q) + STOP PIN y ;\nEND SCANCHAINS\n",
    ));
    let spaced = chains(&file(
        "SCANCHAINS 1 ;\n - a + COMMONSCANPINS ( IN SI ) ( OUT SO ) + START PIN x + FLOATING C1 ( IN D ) ( OUT Q ) + STOP PIN y ;\nEND SCANCHAINS\n",
    ));
    assert_eq!(glued, spaced);
    assert_eq!(
        glued[0].common,
        Some((Some("SI".into()), Some("SO".into())))
    );
    // The scanner is the same in every section: a glued point reads as a spaced one.
    let place = |p: &str| {
        let src = file(&format!(
            "COMPONENTS 1 ;\n - u1 INV + PLACED {p} N ;\nEND COMPONENTS\n"
        ));
        format!("{:?}", read_ok(&src).0.components[0].place)
    };
    assert_eq!(place("(10 20)"), place("( 10 20 )"));
    assert_eq!(place("(10 20 )"), place("( 10 20 )"));
}
