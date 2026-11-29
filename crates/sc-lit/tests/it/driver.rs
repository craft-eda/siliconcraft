//! The driver of one case: each rule of `run_case` has a case that passes and one that fails.

use sc_lit::{Case, Failure, Outcome, Reference, run_case};

fn ok(printed: &str) -> Outcome {
    Outcome {
        printed: printed.to_owned(),
        function: Ok(()),
        reference: Ok(()),
    }
}

fn fail(code: &str) -> Failure {
    Failure {
        code: code.to_owned(),
        message: format!("{code} failed"),
        bad_request: false,
    }
}

const CASE: &str = "# RUN: p\n# CHECK: one\n# CHECK-NEXT: two\ninput\n";

fn echo(_: &Case, mutation: Option<&str>) -> Result<Outcome, Failure> {
    match mutation {
        None => Ok(ok("one\ntwo\n")),
        Some("changes") => Ok(ok("one\nthree\n")),
        Some("same") => Ok(ok("one\ntwo\n")),
        Some("breaks") => Err(fail("X")),
        Some("function") => Ok(Outcome {
            function: Err("another function".to_owned()),
            ..ok("one\ntwo\n")
        }),
        Some(_) => Err(Failure {
            bad_request: true,
            ..fail("Y")
        }),
    }
}

#[test]
fn a_case_that_meets_its_check_lines_passes() {
    assert_eq!(run_case("c", CASE, &echo), Ok(()));
}

#[test]
fn a_case_with_the_wrong_output_fails_with_the_output_in_the_message() {
    let text = CASE.replace("two", "four");
    let e = run_case("c", &text, &echo).unwrap_err();
    assert!(
        e.contains("`CHECK-NEXT: four`") && e.contains("the output was"),
        "{e}"
    );
}

#[test]
fn a_case_without_check_lines_fails() {
    let e = run_case("c", "# RUN: p\ninput\n", &echo).unwrap_err();
    assert!(e.contains("no CHECK line"), "{e}");
}

#[test]
fn a_function_or_a_reference_that_differs_fails_the_case() {
    let function = |_: &Case, _: Option<&str>| {
        Ok(Outcome {
            function: Err("another function".to_owned()),
            ..ok("one\ntwo\n")
        })
    };
    let e = run_case("c", CASE, &function).unwrap_err();
    assert!(
        e.contains("does not keep the function") && e.contains("another function"),
        "{e}"
    );
    let reference = |_: &Case, _: Option<&str>| {
        Ok(Outcome {
            reference: Err("not the same network".to_owned()),
            ..ok("one\ntwo\n")
        })
    };
    let e = run_case("c", CASE, &reference).unwrap_err();
    assert!(
        e.contains("recorded reference") && e.contains("not the same network"),
        "{e}"
    );
}

#[test]
fn expect_diag_needs_that_code() {
    let text = "# RUN: p\n# EXPECT-DIAG: X\ninput\n";
    let fails_x = |_: &Case, _: Option<&str>| Err(fail("X"));
    assert_eq!(run_case("c", text, &fails_x), Ok(()));
    let fails_z = |_: &Case, _: Option<&str>| Err(fail("Z"));
    let e = run_case("c", text, &fails_z).unwrap_err();
    assert!(e.contains("expected X, got Z"), "{e}");
    let e = run_case("c", text, &echo).unwrap_err();
    assert!(e.contains("the run succeeded"), "{e}");
}

#[test]
fn a_failed_run_without_expect_diag_fails_the_case() {
    let fails = |_: &Case, _: Option<&str>| Err(fail("X"));
    let e = run_case("c", CASE, &fails).unwrap_err();
    assert!(
        e.contains("the run failed") && e.contains("X failed"),
        "{e}"
    );
}

#[test]
fn a_mutation_must_be_detected_by_some_check() {
    for name in ["changes", "breaks", "function"] {
        let text = format!("{CASE}# MUTATE: {name}\n");
        assert_eq!(run_case("c", &text, &echo), Ok(()), "{name}");
    }
    let e = run_case("c", &format!("{CASE}# MUTATE: same\n"), &echo).unwrap_err();
    assert!(e.contains("`same` is not detected"), "{e}");
}

#[test]
fn a_mutation_that_does_not_exist_fails_the_case_and_is_no_detection() {
    let e = run_case("c", &format!("{CASE}# MUTATE: nothing\n"), &echo).unwrap_err();
    assert!(e.contains("Y failed"), "{e}");
}

#[test]
fn the_reference_line_has_six_fields_and_prints_back() {
    let body = "abc \"read_aiger {in}; strash; balance; write_aiger {out}\" bd23 x.ref.aig isomorphic 2026-11-28";
    let r = Reference::parse(body).unwrap();
    assert_eq!(r.tool, "abc");
    assert_eq!(
        r.command,
        "read_aiger {in}; strash; balance; write_aiger {out}"
    );
    assert_eq!((r.commit.as_str(), r.file.as_str()), ("bd23", "x.ref.aig"));
    assert_eq!(
        (r.compare.as_str(), r.date.as_str()),
        ("isomorphic", "2026-11-28")
    );
    assert_eq!(r.text(), body);
    assert!(Reference::parse("abc balance bd23 x.ref.aig isomorphic d").is_err());
    assert!(Reference::parse("abc \"c\" bd23 x.ref.aig isomorphic").is_err());
    let c = Case::parse(&format!("# RUN: p\n# EXPECT-REF: {body}\nin\n")).unwrap();
    assert_eq!(c.reference, Some(r));
    let e = Case::parse(&format!(
        "# RUN: p\n# EXPECT-REF: {body}\n# EXPECT-REF: {body}\n"
    ))
    .unwrap_err();
    assert_eq!(e.message, "a second `EXPECT-REF:` line");
}

#[test]
fn a_blessed_case_passes_the_driver() {
    let blessed = sc_lit::bless("# RUN: p\n# CHECK: stale\ninput\n", "one\ntwo\n");
    assert_eq!(
        blessed,
        "# RUN: p\ninput\n# CHECK: one\n# CHECK-NEXT: two\n"
    );
    assert_eq!(run_case("c", &blessed, &echo), Ok(()));
}
