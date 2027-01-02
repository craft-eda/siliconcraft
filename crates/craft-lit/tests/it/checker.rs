//! The matcher: each directive has a case that passes and a case that fails with its message.

use craft_lit::{Check, Kind, matches};

fn c(kind: Kind, text: &str, line: usize) -> Check {
    Check {
        kind,
        text: text.to_owned(),
        line,
    }
}

const OUT: &str = "alpha one\nbeta two\ngamma three\ndelta four\n";

#[test]
fn check_finds_texts_in_order() {
    let ok = [c(Kind::Check, "alpha", 1), c(Kind::Check, "gamma", 2)];
    assert_eq!(matches(&ok, OUT), Ok(()));
    let wrong_order = [c(Kind::Check, "gamma", 1), c(Kind::Check, "beta", 2)];
    let e = matches(&wrong_order, OUT).unwrap_err();
    assert!(e.contains("line 2") && e.contains("`CHECK: beta`"), "{e}");
}

#[test]
fn check_matches_a_substring_of_a_line() {
    assert_eq!(matches(&[c(Kind::Check, "ta tw", 1)], OUT), Ok(()));
    assert!(matches(&[c(Kind::Check, "zeta", 1)], OUT).is_err());
}

#[test]
fn a_second_check_may_match_on_the_line_of_the_first_after_it() {
    let ok = [c(Kind::Check, "alpha", 1), c(Kind::Check, "one", 2)];
    assert_eq!(matches(&ok, OUT), Ok(()));
    let behind = [c(Kind::Check, "one", 1), c(Kind::Check, "alpha", 2)];
    assert!(matches(&behind, OUT).is_err());
}

#[test]
fn next_needs_the_following_line() {
    let ok = [c(Kind::Check, "alpha", 1), c(Kind::Next, "beta", 2)];
    assert_eq!(matches(&ok, OUT), Ok(()));
    let skip = [c(Kind::Check, "alpha", 1), c(Kind::Next, "gamma", 2)];
    let e = matches(&skip, OUT).unwrap_err();
    assert!(
        e.contains("`CHECK-NEXT: gamma`") && e.contains("`beta two`"),
        "{e}"
    );
    let at_end = [c(Kind::Check, "delta", 1), c(Kind::Next, "x", 2)];
    let e = matches(&at_end, OUT).unwrap_err();
    assert!(e.contains("<end of output>"), "{e}");
}

#[test]
fn not_holds_between_two_matches() {
    let ok = [
        c(Kind::Check, "alpha", 1),
        c(Kind::Not, "zzz", 2),
        c(Kind::Check, "gamma", 3),
    ];
    assert_eq!(matches(&ok, OUT), Ok(()));
    let bad = [
        c(Kind::Check, "alpha", 1),
        c(Kind::Not, "beta", 2),
        c(Kind::Check, "gamma", 3),
    ];
    let e = matches(&bad, OUT).unwrap_err();
    assert!(
        e.contains("`CHECK-NOT: beta`") && e.contains("output line 2"),
        "{e}"
    );
}

#[test]
fn not_ignores_text_outside_its_region() {
    // `alpha` is before the region, `delta` after it.
    let ok = [
        c(Kind::Check, "alpha", 1),
        c(Kind::Not, "delta", 2),
        c(Kind::Check, "gamma", 3),
    ];
    assert_eq!(matches(&ok, OUT), Ok(()));
    let before = [
        c(Kind::Check, "beta", 1),
        c(Kind::Not, "alpha", 2),
        c(Kind::Check, "delta", 3),
    ];
    assert_eq!(matches(&before, OUT), Ok(()));
}

#[test]
fn a_last_not_covers_the_rest_of_the_output() {
    let bad = [c(Kind::Check, "alpha", 1), c(Kind::Not, "four", 2)];
    assert!(matches(&bad, OUT).is_err());
    let ok = [c(Kind::Check, "alpha", 1), c(Kind::Not, "five", 2)];
    assert_eq!(matches(&ok, OUT), Ok(()));
}

#[test]
fn a_first_not_covers_the_start_of_the_output() {
    let bad = [c(Kind::Not, "alpha", 1), c(Kind::Check, "gamma", 2)];
    assert!(matches(&bad, OUT).is_err());
}

#[test]
fn not_sees_text_on_the_line_of_the_next_match_before_it() {
    let out = "x y z\n";
    let bad = [c(Kind::Not, "x", 1), c(Kind::Check, "z", 2)];
    assert!(matches(&bad, out).is_err());
    // The `z` of the match itself is not in the region before it.
    let ok = [c(Kind::Not, "z", 1), c(Kind::Check, "z", 2)];
    assert_eq!(matches(&ok, out), Ok(()));
    let after = [
        c(Kind::Check, "x", 1),
        c(Kind::Not, "z z", 2),
        c(Kind::Check, "z", 3),
    ];
    assert_eq!(matches(&after, out), Ok(()));
}

#[test]
fn dag_matches_in_any_order() {
    let ok = [c(Kind::Dag, "gamma", 1), c(Kind::Dag, "beta", 2)];
    assert_eq!(matches(&ok, OUT), Ok(()));
    let missing = [c(Kind::Dag, "gamma", 1), c(Kind::Dag, "zzz", 2)];
    let e = matches(&missing, OUT).unwrap_err();
    assert!(e.contains("`CHECK-DAG: zzz`"), "{e}");
}

#[test]
fn a_dag_run_ends_at_its_last_match() {
    let ok = [
        c(Kind::Dag, "gamma", 1),
        c(Kind::Dag, "beta", 2),
        c(Kind::Check, "delta", 3),
    ];
    assert_eq!(matches(&ok, OUT), Ok(()));
    let behind = [
        c(Kind::Dag, "gamma", 1),
        c(Kind::Dag, "beta", 2),
        c(Kind::Check, "alpha", 3),
    ];
    assert!(matches(&behind, OUT).is_err());
}

#[test]
fn two_dag_lines_of_one_text_need_two_places() {
    let out = "k\nk\n";
    let ok = [c(Kind::Dag, "k", 1), c(Kind::Dag, "k", 2)];
    assert_eq!(matches(&ok, out), Ok(()));
    let bad = [c(Kind::Dag, "k", 1), c(Kind::Dag, "k", 2)];
    assert!(matches(&bad, "k\n").is_err());
}

#[test]
fn a_not_before_a_dag_run_holds_before_its_first_match() {
    let bad = [
        c(Kind::Not, "beta", 1),
        c(Kind::Dag, "gamma", 2),
        c(Kind::Dag, "delta", 3),
    ];
    assert!(matches(&bad, OUT).is_err());
}

#[test]
fn no_check_matches_any_output() {
    assert_eq!(matches(&[], OUT), Ok(()));
}

#[test]
fn next_with_no_text_is_an_empty_line() {
    let out = "alpha\n\nbeta\n";
    let ok = [
        c(Kind::Check, "alpha", 1),
        c(Kind::Next, "", 2),
        c(Kind::Next, "beta", 3),
    ];
    assert_eq!(matches(&ok, out), Ok(()));
    let not_empty = [c(Kind::Check, "alpha", 1), c(Kind::Next, "", 2)];
    let e = matches(&not_empty, "alpha\nbeta\n").unwrap_err();
    assert!(e.contains("line 2") && e.contains("`beta`"), "{e}");
}
