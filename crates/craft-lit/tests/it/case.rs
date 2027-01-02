//! The case grammar and the blessing.

use craft_lit::{Case, Kind, bless};

const CASE: &str = "# RUN: word(canonicalize)\n# MUTATE: fold:x\nsc.word 1\nmodule \"m\" {\n}\n# CHECK: sc.word 1\n# CHECK-NEXT: module\n# CHECK-NOT: foo\n# CHECK-DAG: }\n";

#[test]
fn a_case_splits_into_header_input_and_checks() {
    let c = Case::parse(CASE).unwrap();
    assert_eq!(c.run, "word(canonicalize)");
    assert_eq!(c.mutate, ["fold:x"]);
    assert_eq!(c.input, "sc.word 1\nmodule \"m\" {\n}\n");
    let kinds: Vec<Kind> = c.checks.iter().map(|k| k.kind).collect();
    assert_eq!(kinds, [Kind::Check, Kind::Next, Kind::Not, Kind::Dag]);
    assert_eq!(c.checks[1].text, "module");
    assert_eq!(c.checks[1].line, 7);
}

fn error(text: &str) -> String {
    Case::parse(text).unwrap_err().to_string()
}

#[test]
fn the_grammar_refuses_what_it_does_not_define() {
    assert_eq!(error("sc.word 1\n"), "line 1: no `RUN:` line");
    assert_eq!(
        error("# RUN: a\n# RUN: b\n"),
        "line 2: a second `RUN:` line"
    );
    assert_eq!(
        error("# RUN: a\n# CHECK-SAME: x\n"),
        "line 2: unknown directive `CHECK-SAME:`"
    );
    assert_eq!(
        error("# RUN: a\n# CHECK:\n"),
        "line 2: `CHECK:` has no text"
    );
    assert_eq!(
        error("# RUN: a\n# CHECK-NEXT: x\n"),
        "line 2: `CHECK-NEXT:` needs a check before it"
    );
    assert_eq!(
        error("# RUN: a\n# CHECK-NOT: x\n# CHECK-NEXT: y\n"),
        "line 3: `CHECK-NEXT:` needs a check before it"
    );
    assert_eq!(
        error("# RUN: a\n# EXPECT-DIAG: X\n# EXPECT-DIAG: Y\n"),
        "line 3: a second `EXPECT-DIAG:` line"
    );
    assert_eq!(
        error("# RUN: a\n# EXPECT-DIAG: X\n# CHECK: y\n"),
        "line 3: `EXPECT-DIAG:` and a `CHECK` line in one case"
    );
}

#[test]
fn a_text_with_a_colon_that_is_no_directive_is_input() {
    let c = Case::parse("# RUN: a\n# not a directive: x\nplain: line\n").unwrap();
    assert_eq!(c.input, "# not a directive: x\nplain: line\n");
}

#[test]
fn check_runs_the_lines_of_the_case() {
    let c = Case::parse(CASE).unwrap();
    assert_eq!(c.check("sc.word 1\nmodule \"m\" {\n}\n"), Ok(()));
    assert!(c.check("sc.word 1\nmodule \"m\" {\nfoo\n}\n").is_err());
}

#[test]
fn bless_writes_the_output_as_check_lines_and_keeps_the_rest() {
    let c = Case::parse(CASE).unwrap();
    let out = "sc.word 1\nmodule \"n\" {\n}\n";
    let blessed = bless(CASE, out);
    assert_eq!(
        blessed,
        "# RUN: word(canonicalize)\n# MUTATE: fold:x\nsc.word 1\nmodule \"m\" {\n}\n# CHECK: sc.word 1\n# CHECK-NEXT: module \"n\" {\n# CHECK-NEXT: }\n"
    );
    let again = Case::parse(&blessed).unwrap();
    assert_eq!(again.input, c.input);
    assert_eq!(again.check(out), Ok(()));
    // Blessing is idempotent.
    assert_eq!(bless(&blessed, out), blessed);
}

#[test]
fn a_check_next_with_no_text_is_read_and_a_check_with_none_is_not() {
    let c = Case::parse("# RUN: a\n# CHECK: x\n# CHECK-NEXT: \n").unwrap();
    assert_eq!(c.checks[1].text, "");
    assert_eq!(c.checks[1].kind, craft_lit::Kind::Next);
}

#[test]
fn the_sdc_line_names_one_file() {
    let c = Case::parse("# RUN: bit(datapath)\n# SDC: tight.sdc\nsc.bit 1\n").unwrap();
    assert_eq!(c.sdc.as_deref(), Some("tight.sdc"));
    assert_eq!(c.input, "sc.bit 1\n");
    assert_eq!(
        error("# RUN: a\n# SDC: x.sdc\n# SDC: y.sdc\n"),
        "line 3: a second `SDC:` line"
    );
    assert_eq!(error("# RUN: a\n# SDC:\n"), "line 2: `SDC:` has no text");
    assert_eq!(Case::parse(CASE).unwrap().sdc, None);
}
