#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::pedantic,
    reason = "tests"
)]

//! The don't care rule for an x that reaches a two-state conversion (rule "Two-state conversion
//! keeps x" of the semantics page) on the recorded worker output `tests/ast/conv_*.json` and
//! `two_state_zero.json`: the conversions that keep the x (T1), the definedness audit (T3), the
//! register that stores an x (T4), the places that keep 0 (T5) and the bit counts (T5b). Each
//! case is a function of the rule set, so that a seeded fault of the mapping (`Mutation`) can be
//! shown to fail it. Values are strings of `0`, `1` and `x`, most significant bit first.

use std::path::PathBuf;

use sc_api::diag::Diagnostic;
use sc_equiv_model::ir::Model;
use sc_equiv_model::rules::{Mutation, Rules};
use sc_equiv_model::verify::verify;
use sc_equiv_rtl::codes::EQV0120;
use sc_equiv_rtl::json::read;

fn map_with(name: &str, rules: &Rules) -> Result<Model, Vec<Diagnostic>> {
    let p = PathBuf::from(crate::manifest_dir())
        .join("tests/ast")
        .join(format!("{name}.json"));
    let bytes = std::fs::read(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display()));
    let (ast, _) = read(&bytes).unwrap();
    sc_equiv_rtl::map::map(&ast, name, None, rules)
}

fn ok(name: &str, rules: &Rules) -> Result<Model, String> {
    let m = map_with(name, rules).map_err(|d| format!("{name}: {d:?}"))?;
    verify(&m).map_err(|d| format!("{name}: {d:?}"))?;
    Ok(m)
}

fn flat(m: &Model, ins: &[(&str, &str)], out: &str) -> String {
    crate::map_array::run_flat(m, ins)
        .remove(out)
        .unwrap_or_else(|| panic!("no output {out}"))
}

/// Checks `got` against `want` for one named value.
fn expect(what: &str, got: String, want: &str) -> Result<(), String> {
    if got == want {
        Ok(())
    } else {
        Err(format!("{what} is {got}, not {want}"))
    }
}

// ---- T1: a conversion keeps the x ----

fn conv_x_case(rules: &Rules) -> Result<(), String> {
    let m = ok("conv_x", rules)?;
    // `xs` is {s[1], x}.
    for (s, want) in [("00", "0x"), ("10", "1x")] {
        for o in ["y_net", "y_blk", "y_cast", "y_arg", "y_ret", "y_port"] {
            expect(&format!("{o} for s = {s}"), flat(&m, &[("s", s)], o), want)?;
        }
    }
    // `xs inside {2'b10}`: 0 when s[1] decides it, x otherwise.
    expect(
        "y_inside for s = 00",
        flat(&m, &[("s", "00")], "y_inside"),
        "0",
    )?;
    expect(
        "y_inside for s = 10",
        flat(&m, &[("s", "10")], "y_inside"),
        "x",
    )
}

#[test]
fn a_conversion_to_a_two_state_type_keeps_the_x() {
    assert_eq!(conv_x_case(&Rules::exact()), Ok(()));
}

#[test]
fn mutation_conversion_reads_zero_is_caught() {
    let e = conv_x_case(&Rules::mutated(Mutation::ConversionReadsZero)).unwrap_err();
    assert!(e.contains("y_net for s = 00 is 00, not 0x"), "{e}");
}

// ---- T3: a two-state type is not defined ----

fn sel_case(rules: &Rules) -> Result<(), String> {
    let m = ok("conv_sel_x", rules)?;
    let g = |o: &str, s: &str| flat(&m, &[("s", s)], o);
    expect("y_if", g("y_if", "00"), "1x10")?;
    expect("y_case", g("y_case", "00"), "01xx")?;
    expect("y_cond", g("y_cond", "00"), "100x")?;
    // The branches agree: the value is defined.
    expect("y_agree", g("y_agree", "00"), "0101")?;
    // The statements after the `case` of a function run in each arm: 3 and 7 merge.
    expect("y_fn", g("y_fn", "00"), "0x11")?;
    // `unique case` without a match assigns x to a two-state variable.
    expect("y_uniq for s = 10", g("y_uniq", "10"), "xxxx")?;
    expect("y_uniq for s = 00", g("y_uniq", "00"), "0001")
}

#[test]
fn if_case_and_conditional_on_a_two_state_variable_that_holds_an_x_merge() {
    assert_eq!(sel_case(&Rules::exact()), Ok(()));
}

#[test]
fn mutation_carry_reads_type_is_caught() {
    let e = sel_case(&Rules::mutated(Mutation::CarryReadsType)).unwrap_err();
    assert!(e.contains("EQV0182") || e.starts_with("y_fn is "), "{e}");
}

/// `lw` copies a two-state variable written on a unique no-match path, so it may be x and the
/// bit count of it is refused.
fn def_audit_case(rules: &Rules) -> Result<(), String> {
    match map_with("conv_def_audit", rules) {
        Err(d) if *d[0].code() == EQV0120 => Ok(()),
        Err(d) => Err(format!("another refusal: {d:?}")),
        Ok(_) => Err("the bit count of a copy of an x-able two-state variable maps".to_owned()),
    }
}

#[test]
fn a_two_state_variable_written_on_a_violation_path_is_not_defined() {
    assert_eq!(def_audit_case(&Rules::exact()), Ok(()));
}

#[test]
fn mutation_two_state_defined_by_type_is_caught() {
    let e = def_audit_case(&Rules::mutated(Mutation::TwoStateDefinedByType)).unwrap_err();
    assert!(e.contains("maps"), "{e}");
}

/// The overlap of a `unique` construct is x for a two-state variable.
fn violation_case(rules: &Rules) -> Result<(), String> {
    let m = ok("comb_unique", rules)?;
    expect("yb for an overlap", flat(&m, &[("s", "01")], "yb"), "xxxx")
}

#[test]
fn a_unique_violation_is_x_for_a_two_state_variable() {
    assert_eq!(violation_case(&Rules::exact()), Ok(()));
}

#[test]
fn mutation_violation_reads_zero_is_caught() {
    let e = violation_case(&Rules::mutated(Mutation::ViolationReadsZero)).unwrap_err();
    assert!(e.contains("yb for an overlap is 0000"), "{e}");
}

/// A select of a two-state value with an index that may be x reads x.
fn x_index_case(rules: &Rules) -> Result<(), String> {
    let m = ok("array_two_state_x", rules)?;
    let g = |o: &str| flat(&m, &[("s", "00")], o);
    expect("b_x", g("b_x"), "x")?;
    expect("p_x", g("p_x"), "xxxx")?;
    expect("y_x_short", g("y_x_short"), "xxxxxxxx")?;
    expect("y_x_all_equal", g("y_x_all_equal"), "xxxxxxxx")
}

#[test]
fn a_two_state_select_by_an_index_that_may_be_x_reads_x() {
    assert_eq!(x_index_case(&Rules::exact()), Ok(()));
}

#[test]
fn mutation_x_index_reads_zero_is_caught() {
    let e = x_index_case(&Rules::mutated(Mutation::XIndexReadsZero)).unwrap_err();
    assert!(e.contains("b_x is 0, not x"), "{e}");
    // The table form is caught as well, when only it is checked.
    let m = ok(
        "array_two_state_x",
        &Rules::mutated(Mutation::XIndexReadsZero),
    )
    .unwrap();
    assert_eq!(
        flat(&m, &[("s", "00")], "y_x_short"),
        "00000000",
        "the table select reads 0 under the fault"
    );
}

// ---- T4: a register stores the x ----

fn reg_case(rules: &Rules) -> Result<(), String> {
    let m = ok("conv_reg_x", &Rules::exact())?;
    let steps: [&[(&str, &str)]; 3] = [&[("s", "00")], &[("s", "00")], &[("s", "00")]];
    let got = crate::map_ff::run_with(&m, "clk", &steps, rules);
    let col = |o: &str| -> Vec<String> { got.iter().map(|s| s[o].clone()).collect() };
    // The two-state register starts at 0; an enable that may be x merges 00 and 01.
    for (what, got, want) in [
        ("st", col("st"), ["00", "0x", "0x"]),
        // The bit the branches agree on keeps its value, the x bit merges.
        ("y_agree", col("y_agree"), ["0110", "0110", "0110"]),
        ("y_x", col("y_x"), ["1010", "1xx0", "1xx0"]),
    ] {
        if got != want {
            return Err(format!("{what} is {got:?}, not {want:?}"));
        }
    }
    Ok(())
}

#[test]
fn a_two_state_register_keeps_the_x_of_its_store_and_a_merge_keeps_the_agreeing_bits() {
    assert_eq!(reg_case(&Rules::exact()), Ok(()));
}

#[test]
fn a_store_that_takes_the_else_on_an_x_condition_fails_the_register_case() {
    let e = reg_case(&Rules::mutated(Mutation::IfOnXTakesElse)).unwrap_err();
    assert!(e.contains("st is"), "{e}");
}

// ---- T5: the places that keep 0 ----

/// Every output is defined and 0 (`z_const` is the converted constant 4'bx01x) for `en = 0`, `k = 3` and a defined `l_in`, except `b_top`.
fn zero_case(rules: &Rules) -> Result<(), String> {
    let m = ok("two_state_zero", rules)?;
    let steps: [&[(&str, &str)]; 1] = [&[("l_in", "1"), ("en", "0"), ("k", "11")]];
    let got = &crate::map_ff::run_with(&m, "clk", &steps, &Rules::exact())[0];
    for (o, want) in [
        ("b_top", "1"),
        ("z_fresh", "0000"),
        ("z_func", "0000"),
        ("z_undr", "0000"),
        ("z_init", "0000"),
        ("z_arr", "0000"),
        ("z_elem", "0000"),
        ("z_part", "0"),
        ("z_reg", "0000"),
        ("z_const", "0010"),
    ] {
        expect(o, got[o].clone(), want)?;
    }
    Ok(())
}

#[test]
fn the_places_without_an_x_source_keep_0() {
    assert_eq!(zero_case(&Rules::exact()), Ok(()));
}

/// The error of `zero_case` under `m` names `output` and the value is x somewhere.
fn caught_at(m: Mutation, output: &str) {
    let e = zero_case(&Rules::mutated(m)).unwrap_err();
    assert!(e.starts_with(&format!("{output} is ")), "{m:?}: {e}");
    assert!(e.contains('x'), "{m:?}: {e}");
}

#[test]
fn mutation_conversion_makes_x_is_caught() {
    caught_at(Mutation::ConversionMakesX, "b_top");
}

#[test]
fn mutation_fresh_reads_x_is_caught() {
    caught_at(Mutation::FreshReadsX, "z_fresh");
}

#[test]
fn mutation_init_fill_x_is_caught() {
    caught_at(Mutation::InitFillX, "z_init");
}

#[test]
fn mutation_array_fill_x_is_caught() {
    caught_at(Mutation::ArrayFillX, "z_arr");
}

#[test]
fn mutation_elem_select_fill_x_is_caught() {
    caught_at(Mutation::ElemSelectFillX, "z_elem");
}

#[test]
fn mutation_register_starts_x_is_caught() {
    caught_at(Mutation::RegisterStartsX, "z_reg");
}

#[test]
fn mutation_undriven_fill_x_is_caught() {
    caught_at(Mutation::UndrivenFillX, "z_undr");
}

// ---- T5b: bit counts ----

#[test]
fn a_bit_count_of_a_two_state_value_that_may_be_x_is_x() {
    let m = ok("conv_countones", &Rules::exact()).unwrap();
    // An x bit makes the sum, and the difference of `$onehot0`, x in every bit (11.4.3).
    for s in ["00", "10"] {
        assert_eq!(flat(&m, &[("s", s)], "n"), "xxxx", "s = {s}");
        // A one-bit result is extended with defined 0 bits.
        assert_eq!(flat(&m, &[("s", s)], "o"), "000x", "s = {s}");
    }
}

#[test]
fn a_bit_count_of_a_four_state_value_that_may_be_x_is_still_eqv0120() {
    let d = map_with("conv_countones_four", &Rules::exact()).unwrap_err();
    assert_eq!(*d[0].code(), EQV0120, "{d:?}");
    assert!(
        d[0].message
            .contains("`$countones` is applied to a four-state value that may be x"),
        "{}",
        d[0].message
    );
}
