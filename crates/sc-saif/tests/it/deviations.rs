//! Forms that the grammar of Annex I does not have and the reader accepts: each has a note with
//! its own code, the count of its cases and the position of the first.

use craft_api::diag::{Diagnostic, Severity};
use sc_saif::{Content, Expr, Kind, PortDirective};

use crate::{backward, codes, errs, library, line_of, ok, rtl, top};

fn count(notes: &[Diagnostic], code: &str) -> usize {
    notes.iter().filter(|n| n.code().as_str() == code).count()
}

/// Reads `text` and checks the one note of `code`: severity, line, and a detail of the message.
fn check(text: &str, code: &str, line: usize, detail: &str) {
    let (_, notes) = ok(text);
    assert_eq!(count(&notes, code), 1, "{notes:#?}");
    let n = notes.iter().find(|n| n.code().as_str() == code).unwrap();
    assert_eq!(n.severity(), Severity::Note);
    assert_eq!(line_of(text, n), line, "{n:?}");
    assert!(
        n.message.starts_with(&format!("line {line}:")),
        "{}",
        n.message
    );
    assert!(
        n.message.contains(detail),
        "{:?} lacks {detail:?}",
        n.message
    );
}

fn no_note(text: &str, code: &str) {
    let (_, notes) = ok(text);
    assert_eq!(count(&notes, code), 0, "{notes:#?}");
}

#[test]
fn header_items_in_another_order_are_saf0126() {
    let swap = backward("").replace(
        "(DESIGN \"alu\")\n(DATE \"Fri Jan 18 10:30:00 PDT 2002\")",
        "(DATE \"Fri Jan 18 10:30:00 PDT 2002\")\n(DESIGN \"alu\")",
    );
    check(
        &swap,
        "SAF0126",
        5,
        "1 time of a header item that is not in the order of the annex",
    );
    let two = swap.replace(
        "(TIMESCALE 1 ns)\n(DURATION 5000)",
        "(DURATION 5000)\n(TIMESCALE 1 ns)",
    );
    check(&two, "SAF0126", 5, "2 times of a header item");
    // The model does not depend on the order.
    let (a, _) = ok(&two);
    let (b, _) = ok(&backward(""));
    assert_eq!(a.header, b.header);
    no_note(&backward(""), "SAF0126");
    no_note(&library(""), "SAF0126");
    no_note(&rtl(""), "SAF0126");
}

#[test]
fn a_specification_after_a_nested_instance_is_saf0127() {
    let text = backward("(INSTANCE t\n(INSTANCE u)\n(NET (n (T0 1)))\n(PORT (p (T0 1))))");
    check(
        &text,
        "SAF0127",
        14,
        "2 times of a NET, PORT or LEAKAGE after a nested instance",
    );
    let (s, _) = ok(&text);
    assert_eq!(
        (
            top(&s).nets.len(),
            top(&s).ports.len(),
            top(&s).children.len()
        ),
        (1, 1, 1)
    );
    no_note(
        &backward("(INSTANCE t (NET (n (T0 1))) (INSTANCE u (NET (m (T0 1)))))"),
        "SAF0127",
    );
}

#[test]
fn a_mapping_after_a_nested_rtl_instance_is_saf0127() {
    let text = rtl("(INSTANCE a\n(INSTANCE b)\n(PORT (x y))\n(NET (p q)))");
    check(
        &text,
        "SAF0127",
        12,
        "2 times of a NET, PORT or LEAKAGE after a nested instance",
    );
    let (s, _) = ok(&text);
    let Content::Rtl(v) = &s.content else {
        panic!("not an RTL file")
    };
    assert_eq!(
        (v[0].ports.len(), v[0].nets.len(), v[0].children.len()),
        (1, 1, 1)
    );
    // The grammar order of Syntax 50, and a nested declaration with its own mappings, are no cases.
    no_note(
        &rtl("(INSTANCE a (PORT (x y)) (NET (p q)) (INSTANCE b (PORT (u v))))"),
        "SAF0127",
    );
}

#[test]
fn a_virtual_instance_without_exactly_one_port_is_saf0128() {
    let none = backward("(VIRTUAL_INSTANCE \"s\" v)");
    check(
        &none,
        "SAF0128",
        12,
        "1 time of a VIRTUAL_INSTANCE with no PORT or more than one",
    );
    let two = backward("(VIRTUAL_INSTANCE \"s\" v (PORT (a (T0 1))) (PORT (b (T0 2))))");
    check(&two, "SAF0128", 12, "1 time of a VIRTUAL_INSTANCE");
    assert_eq!(top(&ok(&two).0).ports.len(), 2);
    // One PORT with several entries is the grammar.
    no_note(
        &backward("(VIRTUAL_INSTANCE \"s\" v (PORT (a (T0 1)) (b (T0 2))))"),
        "SAF0128",
    );
}

#[test]
fn a_construct_without_an_entry_is_saf0129() {
    let text = backward("(INSTANCE t\n(NET)\n(PORT)\n(LEAKAGE))");
    check(
        &text,
        "SAF0129",
        13,
        "3 times of a NET, PORT or LEAKAGE construct with no entry",
    );
    let t = top(&ok(&text).0).clone();
    assert!(t.nets.is_empty() && t.ports.is_empty() && t.leakage.is_empty());
    // A module PORT needs a name (Syntax 37), a module LEAKAGE may be empty.
    let lib = library("(LIBRARY \"l\" (MODULE M (PORT) (LEAKAGE)))");
    check(
        &lib,
        "SAF0129",
        10,
        "1 time of a NET, PORT or LEAKAGE construct with no entry",
    );
    no_note(&backward("(INSTANCE t (NET (n)) (PORT (p)))"), "SAF0129");
}

#[test]
fn a_port_list_in_a_module_is_saf0130() {
    let text = library(
        "(LIBRARY \"l\" (MODULE M\n(PORT (A (IOPATH B)) (B (IOPATH A)))\n(PORT C (IOPATH A))\n(PORT (D (IOPATH A)))))",
    );
    check(
        &text,
        "SAF0130",
        11,
        "2 times of a PORT declaration of a MODULE in the form of the annex example",
    );
    let Content::Library(l) = &ok(&text).0.content else {
        panic!()
    };
    assert_eq!(l[0].modules[0].ports.len(), 4);
    no_note(
        &library("(LIBRARY \"l\" (MODULE M (PORT C (IOPATH A))))"),
        "SAF0130",
    );
}

#[test]
fn names_that_are_no_identifier_are_saf0131_with_the_first() {
    // A divider `/` header: `.u` has an unescaped `.`, `1a` starts with a digit, `a-b` has a `-`.
    let text = backward(
        "(INSTANCE .u\n(NET (1a (T0 1)) (a-b (T0 1)) (ok\\[3\\] (T0 1)) (ok2[3] (T0 1)) (\\1clk (T0 1)) (a\\.b (T0 1)) (clk_net (T0 1))))",
    );
    check(
        &text,
        "SAF0131",
        12,
        "3 times of a name that is not an identifier by I.2.9 (first: `.u`)",
    );
    // The valid forms of I.2.9 give no note.
    no_note(
        &backward(
            "(INSTANCE u1/u2 (NET (clk (T0 1)) (clk_net (T0 1)) (clk[4] (T0 1)) (clk\\#4 (T0 1)) (clk\\(4\\) (T0 1)) (\\1clk (T0 1)) (mod\\/net (T0 1))))",
        ),
        "SAF0131",
    );
    // Parts of a name: an empty segment, a bad bus bit.
    for bad in [
        "u1//u2", "/u1", "u1/", "a[]", "a[x]", "[3]", "a[3]b", "a$b", "9",
    ] {
        let t = backward(&format!("(INSTANCE {bad})"));
        check(&t, "SAF0131", 12, &format!("(first: `{bad}`)"));
    }
    // With the divider `.` of the default, `/` is the bad character.
    let dot = backward("(INSTANCE u1.u2 (NET (n (T0 1))))").replace("(DIVIDER /)", "(DIVIDER .)");
    no_note(&dot, "SAF0131");
    let slash = backward("(INSTANCE u1/u2)").replace("(DIVIDER /)", "(DIVIDER .)");
    check(&slash, "SAF0131", 12, "(first: `u1/u2`)");
}

#[test]
fn every_kind_of_name_is_checked() {
    // The pin of a condition, the pins of an IOPATH, a port name, a module name, an RTL name.
    for (text, first) in [
        (backward("(INSTANCE t (LEAKAGE (COND 1x (T1 1))))"), "1x"),
        (backward("(INSTANCE t (PORT (p (IOPATH 2y (TC 1)))))"), "2y"),
        (
            backward(
                "(INSTANCE t (PORT (p (COND A (RISE) (IOPATH B (TC 1) IOPATH 3z (TC 2)) COND_DEFAULT (TC 0)))))",
            ),
            "3z",
        ),
        (backward("(INSTANCE t (PORT (4p (T0 1))))"), "4p"),
        (library("(LIBRARY \"l\" (MODULE 5M))"), "5M"),
        (library("(LIBRARY \"l\" (MODULE M (PORT 6P)))"), "6P"),
        (
            library("(LIBRARY \"l\" (MODULE M (PORT P (COND 7c RISE_FALL))))"),
            "7c",
        ),
        (
            library("(LIBRARY \"l\" (MODULE M (PORT P (IOPATH 8i))))"),
            "8i",
        ),
        (rtl("(INSTANCE a (PORT (x$ y)))"), "x$"),
        (rtl("(INSTANCE a (NET (x y-z)))"), "y-z"),
        (rtl("(INSTANCE a-b)"), "a-b"),
    ] {
        let (_, notes) = ok(&text);
        let n = notes
            .iter()
            .find(|n| n.code().as_str() == "SAF0131")
            .unwrap_or_else(|| panic!("no note for {first}: {notes:#?}"));
        assert!(
            n.message.contains(&format!("(first: `{first}`)")),
            "{}",
            n.message
        );
    }
}

#[test]
fn an_iopath_form_wider_than_the_example_is_noted_as_the_example_form() {
    let text = backward(
        "(INSTANCE t (PORT (p (COND A (RISE) (IOPATH A (TC 1) IOPATH B) (TC 2) COND_DEFAULT (TC 0)))))",
    );
    check(
        &text,
        "SAF0123",
        12,
        "1 time of IOPATH in the form of the annex example",
    );
    let (s, _) = ok(&text);
    let sc_saif::Body::Path(p) = &top(&s).ports[0].cond[0].items[0].body else {
        panic!()
    };
    assert_eq!(p.items.len(), 2);
    assert_eq!(p.items[1].ports, ["B".into()]);
    assert_eq!(p.items[1].toggle.value, 2.0);
}

#[test]
fn a_forward_file_without_the_lib_marker_is_read_by_its_first_construct() {
    let lib = rtl("(LIBRARY \"l\" (MODULE M (PORT A (IOPATH B))))");
    check(
        &lib,
        "SAF0132",
        10,
        "the header has no `lib` marker and the first construct is a LIBRARY",
    );
    let (s, _) = ok(&lib);
    assert_eq!(s.kind, Kind::LibraryForward);
    assert_eq!(s.header.lib_marker, None);
    assert_eq!(s.stats().modules, 1);
    // An instance first, or nothing, is an RTL forward file and has no such note.
    no_note(&rtl("(INSTANCE a)"), "SAF0132");
    assert_eq!(ok(&rtl("")).0.kind, Kind::RtlForward);
    // The marker says it already.
    no_note(&library("(LIBRARY \"l\")"), "SAF0132");
    // A time scale in the header of a forward file is an error whichever kind the content gives.
    let text = rtl("(LIBRARY \"l\")").replace("(DIVIDER /)", "(DIVIDER /)\n(TIMESCALE 1 ns)");
    let d = errs(&text);
    assert_eq!(d[0].code().as_str(), "SAF0109");
    assert!(d[0].message.contains("`TIMESCALE`"), "{}", d[0].message);
}

#[test]
fn the_state_dependent_toggle_directive_example_of_i4_5_reads_verbatim() {
    // No spaces around `*`, as the annex prints it.
    let (s, notes) = ok(&library(
        "(LIBRARY \"l\" (MODULE M (PORT Y (COND (A*B) RISE_FALL
COND A RISE_FALL
COND B RISE_FALL
COND_DEFAULT))))",
    ));
    let Content::Library(l) = &s.content else {
        panic!()
    };
    let PortDirective::Cond(c) = &l[0].modules[0].ports[0].directives[0] else {
        panic!()
    };
    assert_eq!(c.items.len(), 3);
    assert!(c.items.iter().all(|i| i.rise_fall && i.paths.is_none()));
    assert_eq!(
        c.items[0].cond,
        Expr::And(vec![Expr::Port("A".into()), Expr::Port("B".into())])
    );
    assert_eq!(c.items[1].cond, Expr::Port("A".into()));
    assert!(c.default.as_ref().is_some_and(|d| !d.rise_fall));
    assert_eq!(codes(&notes), ["SAF0119"], "{notes:?}");
}
