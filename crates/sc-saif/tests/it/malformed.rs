//! Bad input: a diagnostic with a code, a line and a detail, and no panic.

use craft_api::diag::Severity;
use sc_saif::{MAX_ERRORS, MAX_EXPR_DEPTH, MAX_INSTANCE_DEPTH, read};

use crate::{backward, codes, errs, first_error, library, ok, rtl};

/// A file that uses every kind of construct, for the truncation test.
fn sample() -> String {
    backward(
        "(INSTANCE \"d\" top
(NET (a (T0 1) (T1 2) (TC 3)) (b\\[1\\] (IG 4)))
(PORT (p (T0 8) (COND A (RISE) (TC 1) COND_DEFAULT (TC 2)) (IOPATH B (TC 1) IOPATH_DEFAULT (TC 2))))
(LEAKAGE (COND (A * !B) (T1 1) (T0 2) COND_DEFAULT (T1 3)))
(INSTANCE u (NET (x (T0 1)))))
(VIRTUAL_INSTANCE \"seq\" r (PORT (Q (T0 1))))",
    )
}

#[test]
fn every_strict_prefix_of_a_file_is_an_error_and_none_panics() {
    for text in [
        sample(),
        library(
            "(LIBRARY \"l\" (MODULE M (PORT A (COND B RISE_FALL (IOPATH C) COND_DEFAULT)) (LEAKAGE (COND (A | B) COND_DEFAULT))))",
        ),
        rtl("(INSTANCE \"d\" a (PORT (x y \"s\")) (NET (p q)) (INSTANCE b))"),
    ] {
        assert!(read(text.as_bytes(), "t").is_ok());
        for end in 0..text.trim_end().len() {
            if !text.is_char_boundary(end) {
                continue;
            }
            let prefix = &text[..end];
            let r = read(prefix.as_bytes(), "t.saif");
            let d = r
                .err()
                .unwrap_or_else(|| panic!("a prefix of {end} bytes reads:\n{prefix}"));
            assert!(d.iter().all(|d| d.severity() == Severity::Error));
        }
    }
}

#[test]
fn a_truncated_file_says_where_it_ends() {
    let text = "(SAIFILE\n(SAIFVERSION \"2.0\")\n(DIRECTION \"backward\")\n(DURATION 1)\n(INSTANCE top\n(NET (a (T0 1)";
    let d = errs(text);
    assert_eq!(d[0].code().as_str(), "SAF0104");
    assert!(d[0].message.contains("ends inside"), "{}", d[0].message);
    assert!(d[0].message.contains("line 6"), "{}", d[0].message);
}

#[test]
fn bad_numbers_are_saf0107_with_the_text() {
    for (bad, detail) in [
        ("-5", "`-5`"),
        ("+5", "`+5`"),
        ("abc", "`abc`"),
        ("1.2.3", "`1.2.3`"),
        ("1e", "`1e`"),
        ("1e+", "`1e+`"),
        ("0x10", "`0x10`"),
        ("1e999", "`1e999`"),
        ("inf", "`inf`"),
        ("nan", "`nan`"),
        (".", "`.`"),
        ("\"7\"", "the string"),
    ] {
        let text = backward(&format!("(INSTANCE t (NET (n (T0 {bad}))))"));
        first_error(&text, "SAF0107", 12, detail);
    }
}

#[test]
fn a_huge_number_is_one_number_and_reads() {
    let text = backward("(INSTANCE t (NET (n (T0 99999999999999999999999999999))))")
        .replace("(DURATION 5000)", "(DURATION 1e300)");
    let (s, _) = ok(&text);
    assert_eq!(s.header.duration, Some(1e300));
    assert_eq!(crate::top(&s).nets[0].activity.t0(), Some(1e29));
}

#[test]
fn an_unknown_keyword_names_the_keyword_and_the_place() {
    let text = backward("(INSTANCE t (FROB (x 1)) (NET (n (T0 1))))");
    first_error(&text, "SAF0108", 12, "`FROB` is no keyword of an INSTANCE");
    // The reader skips the group and finds the next error too.
    let text = backward("(INSTANCE t (FROB (x 1)) (NET (n (T0 1) (WAT 3))))");
    let d = errs(&text);
    assert_eq!(codes(&d), ["SAF0108", "SAF0108"]);
    assert!(d[1].message.contains("`WAT`"), "{}", d[1].message);
    // Unknown at the top level and in the header.
    first_error(&backward("(MYSTERY)"), "SAF0108", 12, "`MYSTERY`");
    let text = backward("").replace("(DURATION 5000)", "(DURATION 5000)\n(COLOUR \"red\")");
    first_error(&text, "SAF0108", 12, "`COLOUR`");
}

#[test]
fn a_keyword_of_the_annex_in_the_wrong_place_is_saf0109() {
    first_error(
        &backward("(INSTANCE t (NET (n (COND A (TC 1)))))"),
        "SAF0109",
        12,
        "`COND` is not allowed in a net entry",
    );
    first_error(
        &backward("(INSTANCE t (NET (n (IOPATH A (TC 1)))))"),
        "SAF0109",
        12,
        "`IOPATH`",
    );
    first_error(
        &backward("(VIRTUAL_INSTANCE \"s\" r (NET (n (T0 1))))"),
        "SAF0109",
        12,
        "`NET` is not allowed in a VIRTUAL_INSTANCE",
    );
    // A header item after the first instance has its own code.
    first_error(
        &backward("(INSTANCE t) (DATE \"x\")"),
        "SAF0125",
        12,
        "`DATE` is a header item and cannot follow the content",
    );
    // A time scale or duration in a forward file.
    let text = rtl("").replace("(DIVIDER /)", "(DIVIDER /)\n(TIMESCALE 1 ns)");
    first_error(
        &text,
        "SAF0109",
        10,
        "`TIMESCALE` is not part of the header of a forward file",
    );
    let text = library("").replace("(DIVIDER /)", "(DURATION 4)");
    first_error(&text, "SAF0109", 9, "`DURATION`");
}

#[test]
fn a_construct_of_another_kind_of_file_is_saf0124_and_names_both() {
    let other = "belongs to another kind of file and is not allowed in";
    first_error(
        &backward("(LIBRARY \"l\")"),
        "SAF0124",
        12,
        &format!("`LIBRARY` {other} a backward file"),
    );
    first_error(
        &library("(INSTANCE x)"),
        "SAF0124",
        10,
        &format!("`INSTANCE` {other} a library forward file"),
    );
    first_error(
        &library("(VIRTUAL_INSTANCE \"s\" v)"),
        "SAF0124",
        10,
        &format!("`VIRTUAL_INSTANCE` {other} a library forward file"),
    );
    // The first construct decides an RTL file, so a library after an instance is wrong.
    first_error(
        &rtl("(INSTANCE a) (LIBRARY \"l\")"),
        "SAF0124",
        10,
        &format!("`LIBRARY` {other} an RTL forward file"),
    );
    first_error(
        &rtl("(VIRTUAL_INSTANCE \"s\" v)"),
        "SAF0124",
        10,
        &format!("`VIRTUAL_INSTANCE` {other} an RTL forward file"),
    );
    // A library marker with an instance is a header fault the message points at.
    first_error(
        &library("(LIBRARY \"l\") (INSTANCE x)"),
        "SAF0124",
        10,
        "`INSTANCE`",
    );
}

#[test]
fn a_keyword_in_the_wrong_place_has_one_code_on_every_path() {
    // Backward: a library keyword or a timing keyword in the toggle attribute of a COND.
    for (body, word, line) in [
        ("(INSTANCE t (PORT (p (COND A (T0 1)))))", "T0", 12),
        ("(INSTANCE t (PORT (p (COND A (TX 1)))))", "TX", 12),
        (
            "(INSTANCE t (PORT (p (COND A (RISE_FALL)))))",
            "RISE_FALL",
            12,
        ),
        (
            "(INSTANCE t (PORT (p (COND A RISE_FALL (TC 1)))))",
            "RISE_FALL",
            12,
        ),
        // A COND after the COND_DEFAULT.
        (
            "(INSTANCE t (PORT (p (COND A (TC 1) COND_DEFAULT (TC 2) COND B (TC 3)))))",
            "COND",
            12,
        ),
        // Leakage items take T1 and T0 only.
        ("(INSTANCE t (LEAKAGE (COND A (T1 1) (TX 2))))", "TX", 12),
        ("(INSTANCE t (LEAKAGE (COND A (T1 1) (TC 2))))", "TC", 12),
        ("(INSTANCE t (LEAKAGE (COND A (T1 1) (RISE))))", "RISE", 12),
        (
            "(INSTANCE t (LEAKAGE (COND A (T1 1) (IOPATH B))))",
            "IOPATH",
            12,
        ),
    ] {
        first_error(
            &backward(body),
            "SAF0109",
            line,
            &format!("`{word}` is not allowed here"),
        );
    }
    // Library: a keyword where COND, COND_DEFAULT or `)` is needed.
    for (body, word) in [
        (
            "(LIBRARY \"l\" (MODULE M (PORT Y (COND A RISE (IOPATH B)))))",
            "RISE",
        ),
        ("(LIBRARY \"l\" (MODULE M (PORT Y (COND A FALL))))", "FALL"),
        (
            "(LIBRARY \"l\" (MODULE M (PORT Y (COND A COND_DEFAULT COND_DEFAULT))))",
            "COND_DEFAULT",
        ),
        ("(LIBRARY \"l\" (MODULE M (LEAKAGE (COND A TX))))", "TX"),
        (
            "(LIBRARY \"l\" (MODULE M (PORT Y (COND A RISE_FALL (TC 1)))))",
            "TC",
        ),
    ] {
        first_error(
            &library(body),
            "SAF0109",
            10,
            &format!("`{word}` is not allowed here"),
        );
    }
    // A word that is no keyword of the annex is SAF0108 on the same paths.
    first_error(
        &backward("(INSTANCE t (PORT (p (COND A (FROB 1)))))"),
        "SAF0108",
        12,
        "`FROB` is no keyword of the annex",
    );
    first_error(
        &backward("(INSTANCE t (LEAKAGE (COND A (T1 1) (FROB 2))))"),
        "SAF0108",
        12,
        "`FROB` is no keyword of the annex",
    );
    first_error(
        &library("(LIBRARY \"l\" (MODULE M (PORT Y (COND A FROB))))"),
        "SAF0108",
        10,
        "`FROB` is no keyword of the annex",
    );
}

#[test]
fn the_leakage_example_of_the_annex_is_unbalanced_and_is_rejected_with_the_keyword_code() {
    // I.3.10.4, verbatim: the parentheses do not balance, so the grammar cannot read it.
    let example = "(INSTANCE c (LEAKAGE
(COND (A * B) (T1 5) (T0 10))
COND (A | B) (T1 6) (T0 9))
(COND_DEFAULT (T1 4) (T0 11)))
)";
    first_error(
        &backward(example),
        "SAF0109",
        14,
        "`COND` is not allowed here, expected `(` or `)` in LEAKAGE",
    );
}

#[test]
fn header_errors_have_their_own_codes() {
    // Missing items.
    let text = "(SAIFILE (DIRECTION \"backward\") (DURATION 1))";
    first_error(text, "SAF0105", 1, "no `SAIFVERSION`");
    let text = "(SAIFILE (SAIFVERSION \"2.0\") (DURATION 1))";
    first_error(text, "SAF0105", 1, "no `DIRECTION`");
    let text = backward("").replace("(DURATION 5000)", "");
    first_error(&text, "SAF0105", 13, "no `DURATION`");
    // An item twice.
    let text = backward("").replace("(DATE", "(DESIGN \"b\")\n(DATE");
    first_error(&text, "SAF0106", 5, "`DESIGN` occurs twice");
    // Divider.
    let text = backward("").replace("(DIVIDER /)", "(DIVIDER :)");
    first_error(&text, "SAF0110", 9, "`:` is not `/` or `.`");
    // An operator character is no divider word.
    let text = backward("").replace("(DIVIDER /)", "(DIVIDER |)");
    first_error(&text, "SAF0103", 9, "expected `/`, `.` or `)`");
    // Time scale.
    for (ts, detail) in [
        ("7 ns", "the factor `7`"),
        ("1000 ns", "the factor `1000`"),
        ("1 xs", "`xs` is not one of"),
        ("1", "is not a time unit"),
        ("0 ns", "the factor `0`"),
    ] {
        let text = backward("").replace("1 ns", ts);
        first_error(&text, "SAF0111", 10, detail);
    }
    // Direction and kind.
    let text = backward("").replace("\"backward\"", "\"sideways\"");
    first_error(
        &text,
        "SAF0112",
        3,
        "\"sideways\" is not \"backward\" or \"forward\"",
    );
    let text = backward("").replace("(SAIFVERSION \"2.0\")", "(SAIFVERSION \"2.0\" \"lib\")");
    first_error(&text, "SAF0112", 3, "`lib` marker");
    let text = backward("").replace("(SAIFVERSION \"2.0\")", "(SAIFVERSION \"2.0\" \"other\")");
    first_error(&text, "SAF0112", 2, "not lib or LIB");
    let text = library("").replace("\"forward\"", "\"backward\"");
    first_error(&text, "SAF0112", 3, "`lib` marker");
}

#[test]
fn an_attribute_twice_in_one_entry_is_saf0113() {
    first_error(
        &backward("(INSTANCE t (NET (n (T1 1) (T0 2) (T1 3))))"),
        "SAF0113",
        12,
        "`T1` occurs twice",
    );
    first_error(
        &backward("(INSTANCE t (LEAKAGE (COND A (T1 1) (T1 2))))"),
        "SAF0113",
        12,
        "`T1` occurs twice",
    );
}

#[test]
fn comb_default_rules_are_saf0114() {
    for defaults in [
        "COND_DEFAULT (TC 1) COND_DEFAULT (TC 2)",
        "COND_DEFAULT (RISE) (TC 1) COND_DEFAULT (RISE) (TC 2)",
        "COND_DEFAULT (RISE) (TC 1) COND_DEFAULT (TC 2)",
        "COND_DEFAULT (TC 1) COND_DEFAULT (FALL) (TC 2)",
        "COND_DEFAULT (RISE) (TC 1) COND_DEFAULT (FALL) (TC 2) COND_DEFAULT (RISE) (TC 3)",
    ] {
        let text = backward(&format!(
            "(INSTANCE t (PORT (p (COND A (TC 1) {defaults}))))"
        ));
        first_error(&text, "SAF0114", 12, "COND_DEFAULT");
    }
    // The allowed forms read.
    for defaults in [
        "COND_DEFAULT (TC 1)",
        "COND_DEFAULT (RISE) (TC 1)",
        "COND_DEFAULT (RISE) (TC 1) COND_DEFAULT (FALL) (TC 2)",
        "COND_DEFAULT (FALL) (TC 2) COND_DEFAULT (RISE) (TC 1)",
    ] {
        ok(&backward(&format!(
            "(INSTANCE t (PORT (p (COND A (TC 1) {defaults}))))"
        )));
    }
}

#[test]
fn grammar_errors_are_saf0103_with_what_was_found() {
    first_error(
        &backward("(INSTANCE)"),
        "SAF0103",
        12,
        "found `)`, expected an instance path",
    );
    first_error(
        &backward("(INSTANCE t (NET (n (T0))))"),
        "SAF0103",
        12,
        "the value of T0",
    );
    first_error(
        &backward("(INSTANCE t (NET (n (T0 1 2))))"),
        "SAF0103",
        12,
        "found `2`",
    );
    first_error(
        &backward("(INSTANCE t (NET (\"n\" (T0 1))))"),
        "SAF0103",
        12,
        "the string \"n\"",
    );
    first_error(
        &backward("(INSTANCE t (PORT (p (COND A (T0 1)))))"),
        "SAF0109",
        12,
        "expected TC, TG, IG or IK",
    );
    first_error(
        &backward("(INSTANCE t (LEAKAGE (COND ))))"),
        "SAF0103",
        12,
        "a pin name",
    );
    first_error(
        &backward("(INSTANCE t (LEAKAGE (COND A ^)))"),
        "SAF0103",
        12,
        "a pin name",
    );
    first_error(
        &backward("(INSTANCE t) stray"),
        "SAF0103",
        12,
        "found `stray`",
    );
    first_error(
        &backward("").replace("(SAIFILE", "(NOTSAIF"),
        "SAF0103",
        1,
        "`SAIFILE`",
    );
    first_error("SAIFILE", "SAF0103", 1, "`(SAIFILE`");
    // Text after the closing parenthesis.
    let text = format!("{} (SAIFILE)", backward(""));
    first_error(&text, "SAF0103", 14, "after the closing");
    // An IOPATH without a toggle attribute at port level.
    first_error(
        &backward("(INSTANCE t (PORT (p (IOPATH A))))"),
        "SAF0103",
        12,
        "needs a toggle attribute",
    );
    // A token that is no word, where COND, COND_DEFAULT or `)` is needed.
    first_error(
        &backward("(INSTANCE t (PORT (p (COND A (TC 1) \"x\"))))"),
        "SAF0103",
        12,
        "found the string \"x\", expected `COND`, `COND_DEFAULT` or `)`",
    );
    // A value is needed, found `)`: the same code in a leakage item.
    first_error(
        &backward("(INSTANCE t (LEAKAGE (COND A (T1))))"),
        "SAF0103",
        12,
        "found `)`, expected the value of T1",
    );
    first_error(
        &backward("(INSTANCE t (LEAKAGE (COND A (T1 1) (T0))))"),
        "SAF0103",
        12,
        "expected the value of T0",
    );
}

#[test]
fn the_same_fault_after_a_default_or_a_path_item_has_the_code_of_the_same_fault_after_a_cond() {
    // A group or a word that is not allowed after the last group of a leakage `COND_DEFAULT`,
    // a library timing `COND_DEFAULT`, a backward `IOPATH` item or its default, and the
    // directive default: the code is that of the same fault after a `COND` item.
    for (text, code, detail) in [
        (
            backward("(INSTANCE t (LEAKAGE (COND A (T1 1) COND_DEFAULT (T1 1) (TX 2))))"),
            "SAF0109",
            "`TX` is not allowed here, expected `)` to end a COND construct",
        ),
        (
            backward("(INSTANCE t (LEAKAGE (COND A (T1 1) COND_DEFAULT (T1 1) COND B)))"),
            "SAF0109",
            "`COND` is not allowed here",
        ),
        (
            backward("(INSTANCE t (LEAKAGE (COND A (T1 1) COND_DEFAULT (T1 1) FROB)))"),
            "SAF0108",
            "`FROB` is no keyword of the annex",
        ),
        (
            library("(LIBRARY \"l\" (MODULE M (LEAKAGE (COND A COND_DEFAULT COND B))))"),
            "SAF0109",
            "`COND` is not allowed here, expected `)` to end a COND directive",
        ),
        (
            backward("(INSTANCE t (PORT (p (IOPATH A (TC 1) COND B (TC 2)))))"),
            "SAF0109",
            "`COND` is not allowed here",
        ),
        (
            backward("(INSTANCE t (PORT (p (IOPATH A (TC 1) (TG 1)))))"),
            "SAF0109",
            "`TG` is not allowed here",
        ),
        (
            backward("(INSTANCE t (PORT (p (IOPATH A (TC 1) IOPATH_DEFAULT (TC 2) (TG 1)))))"),
            "SAF0109",
            "`TG` is not allowed here, expected `)` to end IOPATH",
        ),
        (
            library("(LIBRARY \"l\" (MODULE M (PORT Y (IOPATH A IOPATH_DEFAULT X))))"),
            "SAF0108",
            "`X` is no keyword of the annex, expected `)` to end IOPATH_DEFAULT",
        ),
    ] {
        let line = if text.contains("LIBRARY") { 10 } else { 12 };
        first_error(&text, code, line, detail);
    }
    // The fault after a COND item, for comparison.
    first_error(
        &backward("(INSTANCE t (PORT (p (COND A (TC 1) (TX 2)))))"),
        "SAF0109",
        12,
        "`TX` is not allowed here",
    );
}

#[test]
fn the_time_units_of_table_i1_are_keywords() {
    for unit in ["s", "ms", "us", "ns", "ps", "fs"] {
        first_error(
            &backward(&format!("(INSTANCE t (NET (n ({unit} 1))))")),
            "SAF0109",
            12,
            &format!("`{unit}` is not allowed in a net entry"),
        );
    }
    // A word that is no unit stays SAF0108.
    first_error(
        &backward("(INSTANCE t (NET (n (min 1))))"),
        "SAF0108",
        12,
        "`min` is no keyword of a net entry",
    );
}

#[test]
fn a_close_where_a_toggle_attribute_is_needed_is_at_the_close() {
    // The `)` of a `COND` item without a toggle attribute, and of an `IOPATH_DEFAULT`.
    for (body, at) in [
        ("(INSTANCE t\n(PORT (p (COND A\n)\n)\n))", "\n)\n)\n))"),
        (
            "(INSTANCE t\n(PORT (p (IOPATH A (TC 1)\nIOPATH_DEFAULT\n)\n)\n))",
            "\n)\n)\n))",
        ),
        (
            "(INSTANCE t\n(PORT (p (COND A (RISE)\n)\n)\n))",
            "\n)\n)\n))",
        ),
    ] {
        let text = backward(body);
        let d = errs(&text);
        assert_eq!(d[0].code().as_str(), "SAF0103", "{d:#?}");
        assert!(
            d[0].message
                .contains("found `)`, expected a toggle attribute")
        );
        let want = text.find(at).unwrap() + 1;
        let Some(craft_api::diag::Location::Span { start, end, .. }) = d[0].locations.first()
        else {
            panic!("no span: {:?}", d[0])
        };
        assert_eq!((*start as usize, *end as usize), (want, want + 1), "{body}");
        assert_eq!(&text[want..=want], ")");
    }
}

#[test]
fn nothing_follows_iopath_default_in_a_path_directive() {
    let dir = |tail: &str| {
        library(&format!(
            "(LIBRARY \"l\" (MODULE M (PORT Y (IOPATH A IOPATH_DEFAULT {tail}))))"
        ))
    };
    // A pin, an IOPATH and a second IOPATH_DEFAULT after the default are errors, with the code
    // of a word that is misplaced anywhere else.
    for (tail, code) in [
        ("X", "SAF0108"),
        ("IOPATH B", "SAF0109"),
        ("IOPATH_DEFAULT", "SAF0109"),
    ] {
        first_error(&dir(tail), code, 10, "`)` to end IOPATH_DEFAULT");
    }
    // The grammar form reads, and a default needs an item before it.
    ok(&dir(""));
    first_error(
        &library("(LIBRARY \"l\" (MODULE M (PORT Y (IOPATH IOPATH_DEFAULT))))"),
        "SAF0103",
        10,
        "a pin name after IOPATH",
    );
    // The same in the directive of an SDPD item.
    first_error(
        &library("(LIBRARY \"l\" (MODULE M (PORT Y (COND A (IOPATH B IOPATH_DEFAULT C)))))"),
        "SAF0108",
        10,
        "`)` to end IOPATH_DEFAULT",
    );
}

#[test]
fn a_cond_default_error_is_at_the_default_that_breaks_the_rule() {
    // Two defaults without an edge: the second one is the fault, on its own line.
    let text = backward(
        "(INSTANCE t (PORT (p (COND A (TC 1)
COND_DEFAULT (TC 1)
COND_DEFAULT (TC 2)
)
)
))",
    );
    first_error(&text, "SAF0114", 14, "COND_DEFAULT");
    // Three defaults: the third.
    let text = backward(
        "(INSTANCE t (PORT (p (COND A (TC 1)
COND_DEFAULT (RISE) (TC 1)
COND_DEFAULT (FALL) (TC 2)
COND_DEFAULT (RISE) (TC 3)
)
)
))",
    );
    first_error(&text, "SAF0114", 15, "COND_DEFAULT");
}

#[test]
fn a_timescale_factor_is_a_decimal_number() {
    for (ts, factor) in [("010 ns", 10), ("01 ps", 1), ("0100 us", 100)] {
        let (s, _) = ok(&backward("").replace("1 ns", ts));
        assert_eq!(s.header.timescale.unwrap().factor, factor, "{ts}");
    }
    first_error(
        &backward("").replace("1 ns", "000 ns"),
        "SAF0111",
        10,
        "the factor `000`",
    );
    first_error(
        &backward("").replace("1 ns", "0x1 ns"),
        "SAF0111",
        10,
        "the factor `0x1`",
    );
}

#[test]
fn long_operator_chains_do_not_overflow_the_stack() {
    use sc_saif::Expr;
    // A test thread has a small stack. Each text has a million operators; the model of a
    // left-deep tree would recurse once per operator when it is dropped.
    const N: usize = 1_000_000;
    for op in ["*", "|", "^"] {
        let chain = vec!["A"; N + 1].join(op);
        let text = backward(&format!("(INSTANCE t (LEAKAGE (COND {chain} (T1 1))))"));
        let (s, _) = ok(&text);
        let operands = match &crate::top(&s).leakage[0].items[0].cond {
            Expr::And(v) if op == "*" => v.len(),
            Expr::Or(v) if op == "|" => v.len(),
            Expr::Xor(v) if op == "^" => v.len(),
            other => panic!(
                "{op}: not one node of its operator: {:?}",
                std::mem::discriminant(other)
            ),
        };
        assert_eq!(operands, N + 1, "{op}");
        drop(s);
        // The chain in a library directive.
        let lib = library(&format!(
            "(LIBRARY \"l\" (MODULE M (LEAKAGE (COND {chain}))))"
        ));
        drop(ok(&lib));
        // The expression is dropped on an error path too.
        let bad = backward(&format!("(INSTANCE t (LEAKAGE (COND {chain} (TX 1))))"));
        let d = errs(&bad);
        assert_eq!(d[0].code().as_str(), "SAF0109");
        drop(d);
    }
    // Mixed chains and the lowest-precedence operator over the others.
    let mixed = vec!["A"; N / 4].join(" * ") + " ^ B | " + &vec!["C"; N / 4].join(" ^ ");
    drop(ok(&backward(&format!(
        "(INSTANCE t (LEAKAGE (COND {mixed} (T1 1))))"
    ))));
}

#[test]
fn lexical_errors() {
    first_error(
        &backward("/* open"),
        "SAF0102",
        12,
        "a comment is not closed",
    );
    first_error(
        &backward("(INSTANCE \"open\n)"),
        "SAF0102",
        12,
        "a string is not closed",
    );
    first_error(
        &backward("(INSTANCE t \"open"),
        "SAF0102",
        12,
        "a string is not closed",
    );
    first_error(
        "(SAIFILE (SAIFVERSION \"2.0\") a\\",
        "SAF0117",
        1,
        "a backslash is not followed",
    );
    first_error(
        "(SAIFILE (SAIFVERSION \"2.0\") a\\ b)",
        "SAF0117",
        1,
        "a backslash is not followed",
    );
}

#[test]
fn text_that_is_not_utf8_is_saf0101_with_the_line() {
    let mut bytes = backward("").into_bytes();
    bytes.splice(40..40, [0xff, 0xfe]);
    let d = read(&bytes, "t.saif").unwrap_err();
    assert_eq!(d.len(), 1);
    assert_eq!(d[0].code().as_str(), "SAF0101");
    assert!(d[0].message.starts_with("line 3:"), "{}", d[0].message);
    assert!(read(&[], "t.saif").is_err());
}

#[test]
fn deep_nesting_is_saf0115_and_does_not_overflow_the_stack() {
    let nest = |n: usize| {
        let mut b = String::new();
        for i in 0..n {
            b.push_str(&format!("(INSTANCE i{i} "));
        }
        b.push_str(&")".repeat(n));
        backward(&b)
    };
    // Test threads have small stacks: this runs on one.
    ok(&nest(MAX_INSTANCE_DEPTH));
    first_error(
        &nest(MAX_INSTANCE_DEPTH + 1),
        "SAF0115",
        12,
        "deeper than 256",
    );
    first_error(&nest(100_000), "SAF0115", 12, "deeper than 256");
    // RTL declarations too.
    let mut b = String::new();
    for i in 0..300 {
        b.push_str(&format!("(INSTANCE i{i} "));
    }
    b.push_str(&")".repeat(300));
    let d = errs(&rtl(&b));
    assert_eq!(d[0].code().as_str(), "SAF0115");
    // Conditional expressions: parentheses and `!`.
    let parens = |n: usize| {
        backward(&format!(
            "(INSTANCE t (LEAKAGE (COND {}A{} (T1 1))))",
            "(".repeat(n),
            ")".repeat(n)
        ))
    };
    ok(&parens(MAX_EXPR_DEPTH - 1));
    first_error(
        &parens(MAX_EXPR_DEPTH + 1),
        "SAF0115",
        12,
        "deeper than 128",
    );
    first_error(&parens(50_000), "SAF0115", 12, "deeper than 128");
    let nots = backward(&format!(
        "(INSTANCE t (LEAKAGE (COND {}A (T1 1))))",
        "!".repeat(50_000)
    ));
    first_error(&nots, "SAF0115", 12, "deeper than 128");
    // The ones that read drop without a stack overflow too.
    drop(ok(&nest(MAX_INSTANCE_DEPTH)));
}

#[test]
fn many_errors_stop_at_the_limit_with_saf0116_last() {
    let body: String = (0..500).map(|i| format!("(BAD{i})\n")).collect();
    let d = errs(&backward(&body));
    assert_eq!(d.len(), MAX_ERRORS + 1);
    assert_eq!(d[MAX_ERRORS].code().as_str(), "SAF0116");
    assert!(
        d[..MAX_ERRORS]
            .iter()
            .all(|d| d.code().as_str() == "SAF0108")
    );
    assert!(d[MAX_ERRORS].message.contains("stops after 100 errors"));
    // Errors come in input order.
    let lines: Vec<usize> = d[..MAX_ERRORS]
        .iter()
        .map(|d| crate::line_of(&backward(&body), d))
        .collect();
    assert!(lines.windows(2).all(|w| w[0] < w[1]));
}

#[test]
fn counts_in_the_file_never_size_anything() {
    // A million-looking count in a value reads as a number and costs nothing.
    let text = backward("(INSTANCE t (NET (n (T0 1000000000000) (TC 18446744073709551615))))");
    let (s, _) = ok(&text);
    assert_eq!(
        crate::top(&s).nets[0].activity.tc(),
        Some(18_446_744_073_709_551_615.0)
    );
}

#[test]
fn arbitrary_bytes_never_panic() {
    // A fixed pseudo-random sweep over short inputs built from the tokens of the grammar.
    let toks = [
        "(",
        ")",
        "(SAIFILE",
        "SAIFVERSION",
        "\"2.0\"",
        "DIRECTION",
        "\"backward\"",
        "INSTANCE",
        "NET",
        "PORT",
        "COND",
        "IOPATH",
        "T0",
        "1",
        "*",
        "!",
        "\\",
        "/*",
        "*/",
        "//",
        "\n",
        "\"",
        "x",
        "[3]",
        "COND_DEFAULT",
        "(RISE)",
        "LEAKAGE",
        "LIBRARY",
        "MODULE",
        "VIRTUAL_INSTANCE",
        "DURATION",
    ];
    let mut state = 0x2545_F491_4F6C_DD1Du64;
    let mut next = move || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };
    for _ in 0..20_000 {
        let n = (next() % 24) as usize;
        let mut s = String::new();
        for _ in 0..n {
            s.push_str(toks[(next() % toks.len() as u64) as usize]);
            s.push(' ');
        }
        let _ = read(s.as_bytes(), "fuzz.saif");
    }
}
