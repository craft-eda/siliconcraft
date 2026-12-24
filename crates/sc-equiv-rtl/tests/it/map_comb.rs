#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::pedantic,
    reason = "tests"
)]

//! The mapping of combinational procedural blocks on the recorded worker output
//! (`tests/ast/comb_*.json`, written by `cargo xtask equiv record` from `tests/rtl/comb_*.sv`).
//! The harness maps the design, blasts the top module with the four-state rules and evaluates
//! it on inputs given as strings of `0`, `1` and `x` (most significant bit first).

use std::collections::BTreeMap;
use std::path::PathBuf;

use sc_api::diag::Diagnostic;
use sc_equiv_model::aig::{AigBuilder, Trace, eval};
use sc_equiv_model::blast::{self, Encoding, XLit};
use sc_equiv_model::ir::{Dir, Model, Module};
use sc_equiv_model::rules::Rules;
use sc_equiv_model::verify::verify;
use sc_equiv_rtl::codes::{EQV0101, EQV0122, EQV0147, EQV0152, EQV0155, EQV0164, EQV0192};
use sc_equiv_rtl::json::read;
use sc_equiv_rtl::map::proc_comb::SUPPORTED;
use sc_equiv_rtl::map::{MapOptions, map_noted};

type J = serde_json::Value;

fn bytes(name: &str) -> Vec<u8> {
    let p = PathBuf::from(crate::manifest_dir())
        .join("tests/ast")
        .join(format!("{name}.json"));
    std::fs::read(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display()))
}

fn map_with(name: &str, rules: &Rules) -> Result<Model, Vec<Diagnostic>> {
    let (ast, _) = read(&bytes(name)).unwrap();
    sc_equiv_rtl::map::map(&ast, name, None, rules)
}

fn ok(name: &str) -> Model {
    let m = map_with(name, &Rules::exact()).unwrap_or_else(|d| panic!("{name}: {d:?}"));
    verify(&m).unwrap_or_else(|d| panic!("{name}: {d:?}"));
    m
}

fn err(name: &str) -> Vec<Diagnostic> {
    map_with(name, &Rules::exact()).expect_err(name)
}

fn top(m: &Model) -> &Module {
    &m.modules[m.top.index()]
}

/// Evaluates every output of the top module on the inputs (a missing input is all 0).
pub(crate) fn run(m: &Model, ins: &[(&str, &str)]) -> BTreeMap<String, String> {
    let module = top(m);
    let mut aig = AigBuilder::new();
    let mut inputs = BTreeMap::new();
    let mut values: Vec<bool> = Vec::new();
    for p in module.ports.iter().filter(|p| p.dir == Dir::In) {
        let name = p.name.pieces[0].prefix.clone();
        let text = ins.iter().find(|(n, _)| *n == name).map_or(
            "0".repeat(module.sigs[p.sig.index()].width as usize),
            |(_, t)| (*t).to_owned(),
        );
        let bits: Vec<char> = text.chars().rev().collect();
        assert_eq!(
            bits.len(),
            module.sigs[p.sig.index()].width as usize,
            "{name}"
        );
        let mut xl = Vec::new();
        for (i, c) in bits.iter().enumerate() {
            let v = aig.input(format!("{name}[{i}].v"));
            let x = aig.input(format!("{name}[{i}].x"));
            values.push(*c == '1');
            values.push(*c == 'x');
            xl.push(XLit { v, x });
        }
        inputs.insert(p.sig, xl);
    }
    let b = blast::comb(
        module,
        Encoding::Dual,
        &Rules::exact(),
        &mut aig,
        &inputs,
        false,
    )
    .unwrap_or_else(|r| panic!("blast: {r:?}"));
    let outs: Vec<(String, Vec<XLit>)> = module
        .ports
        .iter()
        .filter(|p| p.dir == Dir::Out)
        .map(|p| (p.name.pieces[0].prefix.clone(), b.sigs[&p.sig].clone()))
        .collect();
    let g = aig.finish().unwrap();
    let trace = Trace {
        init: vec![],
        steps: vec![values],
    };
    let e = eval(&g, &trace);
    outs.into_iter()
        .map(|(n, bits)| {
            let s: String = bits
                .iter()
                .rev()
                .map(|l| {
                    if e.value(0, l.x) {
                        'x'
                    } else if e.value(0, l.v) {
                        '1'
                    } else {
                        '0'
                    }
                })
                .collect();
            (n, s)
        })
        .collect()
}

fn out(m: &Model, ins: &[(&str, &str)], name: &str) -> String {
    run(m, ins)
        .remove(name)
        .unwrap_or_else(|| panic!("no output {name}"))
}

// ---- if, order, constants ----

#[test]
fn if_x_condition_merges_branches() {
    let m = ok("comb_if");
    assert_eq!(
        out(&m, &[("c", "1"), ("a", "0101"), ("b", "0011")], "y"),
        "0101"
    );
    assert_eq!(
        out(&m, &[("c", "0"), ("a", "0101"), ("b", "0011")], "y"),
        "0011"
    );
    // Table 11-20: equal bits stay, the others are x.
    assert_eq!(
        out(&m, &[("c", "x"), ("a", "0101"), ("b", "0011")], "y"),
        "0xx1"
    );
}

#[test]
fn blocking_order() {
    let m = ok("comb_if");
    assert_eq!(out(&m, &[("a", "0011")], "o"), "0100");
}

#[test]
fn constant_if_dead_branch_folds() {
    // The dead branch reads `k`, the target: no loop (verify in `ok`), no latch.
    let m = ok("comb_if");
    assert_eq!(out(&m, &[("b", "0111")], "k"), "0111");
}

// ---- case ----

const CASE_IN: [(&str, &str); 3] = [("a", "0001"), ("b", "0010"), ("d", "0011")];

fn case_out(m: &Model, s: &str, name: &str) -> String {
    let mut ins = CASE_IN.to_vec();
    ins.push(("s", s));
    out(m, &ins, name)
}

#[test]
fn case_x_selector_merges_matching_items_12_5() {
    let m = ok("comb_case");
    assert_eq!(case_out(&m, "00", "yc"), "0001");
    assert_eq!(case_out(&m, "01", "yc"), "0010");
    assert_eq!(case_out(&m, "10", "yc"), "0011");
    // x0 can be 00 (a) or 10 (default d).
    assert_eq!(case_out(&m, "x0", "yc"), "00x1");
    // xx can take every item and the default.
    assert_eq!(case_out(&m, "xx", "yc"), "00xx");
}

#[test]
fn casez_z_item_is_wildcard_12_5_1() {
    let m = ok("comb_case");
    assert_eq!(case_out(&m, "10", "yz"), "0001");
    assert_eq!(case_out(&m, "11", "yz"), "0001");
    assert_eq!(case_out(&m, "01", "yz"), "0010");
    assert_eq!(case_out(&m, "00", "yz"), "0011");
}

#[test]
fn casez_x_selector_bit_merges() {
    let m = ok("comb_case");
    // x1 is 01 (b) or 11 (a); the default cannot be taken.
    assert_eq!(case_out(&m, "x1", "yz"), "00xx");
    assert_eq!(case_out(&m, "1x", "yz"), "0001");
}

#[test]
fn casex_x_item_is_wildcard_12_5_1() {
    let m = ok("comb_case");
    assert_eq!(case_out(&m, "01", "yx"), "0001");
    assert_eq!(case_out(&m, "11", "yx"), "0001");
    assert_eq!(case_out(&m, "00", "yx"), "0011");
}

#[test]
fn case_inside_range() {
    let m = ok("comb_case");
    let at = |a: &str| out(&m, &[("a", a), ("b", "0010"), ("d", "0011")], "yi");
    assert_eq!(at("0000"), "0000");
    assert_eq!(at("0001"), "0010");
    assert_eq!(at("0110"), "0010");
    assert_eq!(at("0111"), "0000");
    assert_eq!(at("1010"), "0011");
    assert_eq!(at("1111"), "0011");
    assert_eq!(at("1000"), "0000");
}

#[test]
fn full_two_state_case_is_not_latch() {
    let m = ok("comb_case");
    assert_eq!(case_out(&m, "10", "ycov"), "0011");
    assert_eq!(case_out(&m, "11", "ycov"), "0001");
    // An x selector still merges the items it can take, never a default.
    assert_eq!(case_out(&m, "x1", "ycov"), "00xx");
}

// ---- unique and priority ----

const U_IN: [(&str, &str); 2] = [("a", "0001"), ("b", "0010")];

fn u_out(m: &Model, extra: &[(&str, &str)], name: &str) -> String {
    let mut ins = U_IN.to_vec();
    ins.extend_from_slice(extra);
    out(m, &ins, name)
}

#[test]
fn unique_no_match_is_x_12_5_3() {
    let m = ok("comb_unique");
    assert_eq!(u_out(&m, &[("s", "00")], "yu"), "0001");
    assert_eq!(u_out(&m, &[("s", "01")], "yu"), "0010");
    assert_eq!(u_out(&m, &[("s", "10")], "yu"), "xxxx");
}

#[test]
fn unique_two_matches_is_x_12_5_3() {
    let m = ok("comb_unique");
    // s = 01 matches `2'b0?` and `2'b?1`.
    assert_eq!(u_out(&m, &[("s", "01")], "ym"), "xxxx");
    assert_eq!(u_out(&m, &[("s", "00")], "ym"), "0001");
    assert_eq!(u_out(&m, &[("s", "11")], "ym"), "0010");
    assert_eq!(u_out(&m, &[("s", "10")], "ym"), "xxxx");
    // The if form: both conditions true.
    assert_eq!(u_out(&m, &[("c", "1"), ("e", "1")], "yi"), "xxxx");
    assert_eq!(u_out(&m, &[("c", "1"), ("e", "0")], "yi"), "0001");
    assert_eq!(u_out(&m, &[("c", "0"), ("e", "1")], "yi"), "0010");
    assert_eq!(u_out(&m, &[("c", "0"), ("e", "0")], "yi"), "xxxx");
}

#[test]
fn unique0_no_match_is_x() {
    let m = ok("comb_unique");
    assert_eq!(u_out(&m, &[("s", "11")], "yu0"), "xxxx");
    assert_eq!(u_out(&m, &[("s", "01")], "yu0"), "0010");
}

#[test]
fn priority_no_match_is_x_12_4_2() {
    let m = ok("comb_unique");
    assert_eq!(u_out(&m, &[("s", "11")], "yp"), "xxxx");
    assert_eq!(u_out(&m, &[("s", "00")], "yp"), "0001");
}

/// Owner ruling: for `unique` and `unique0`, two matching items give x with or without a
/// `default` or `else`; the default covers no match only.
#[test]
fn unique_overlap_with_default_is_x() {
    let m = ok("comb_unique");
    // `yd`: `2'b00` and `2'b0?` both match 00.
    assert_eq!(u_out(&m, &[("s", "00")], "yd"), "xxxx");
    assert_eq!(u_out(&m, &[("s", "01")], "yd"), "0010");
    assert_eq!(u_out(&m, &[("s", "10")], "yd"), "0101");
    // `y0d` (unique0): `2'b0?` and `2'b?1` both match 01.
    assert_eq!(u_out(&m, &[("s", "01")], "y0d"), "xxxx");
    assert_eq!(u_out(&m, &[("s", "00")], "y0d"), "0001");
    assert_eq!(u_out(&m, &[("s", "11")], "y0d"), "0010");
    assert_eq!(u_out(&m, &[("s", "10")], "y0d"), "0101");
    // The if form with `else`: both conditions true.
    assert_eq!(u_out(&m, &[("c", "1"), ("e", "1")], "yic"), "xxxx");
    assert_eq!(u_out(&m, &[("c", "1"), ("e", "0")], "yic"), "0001");
    assert_eq!(u_out(&m, &[("c", "0"), ("e", "0")], "yic"), "0101");
}

#[test]
fn priority_overlap_with_default_takes_the_first_match() {
    let m = ok("comb_unique");
    assert_eq!(u_out(&m, &[("s", "01")], "ypd"), "0001");
    assert_eq!(u_out(&m, &[("s", "11")], "ypd"), "0010");
    assert_eq!(u_out(&m, &[("s", "10")], "ypd"), "0101");
}

#[test]
fn unique_overlap_into_a_two_state_variable_is_x() {
    let m = ok("comb_unique");
    assert_eq!(u_out(&m, &[("s", "01")], "yb"), "xxxx");
    assert_eq!(u_out(&m, &[("s", "00")], "yb"), "0001");
    assert_eq!(u_out(&m, &[("s", "10")], "yb"), "0101");
}

/// The unique rule on the model of the given rules: `Err` with what differs.
fn unique_check(rules: &Rules) -> Result<(), String> {
    let m = map_with("comb_unique", rules).map_err(|d| format!("{d:?}"))?;
    let got = u_out(&m, &[("s", "10")], "yu");
    if got == "xxxx" {
        Ok(())
    } else {
        Err(format!("a unique violation gives {got}, not xxxx"))
    }
}

#[test]
fn mutation_unique_violation_keeps_old_is_caught() {
    use sc_equiv_model::rules::Mutation;
    assert_eq!(unique_check(&Rules::exact()), Ok(()));
    let e = unique_check(&Rules::mutated(Mutation::UniqueViolationKeepsOld)).unwrap_err();
    assert!(e.contains("1001"), "{e}");
}

// ---- partial writes ----

#[test]
fn partial_assignment() {
    let m = ok("comb_part");
    assert_eq!(out(&m, &[("a", "0110"), ("c", "1")], "p"), "1001");
    assert_eq!(out(&m, &[("a", "0101"), ("c", "0")], "p"), "0100");
}

#[test]
fn write_x_index_merges_elements() {
    let m = ok("comb_part");
    assert_eq!(out(&m, &[("i", "10"), ("c", "1")], "v"), "0100");
    // i = x1 can select element 1 or 3: old 0 and new 1 merge there only.
    assert_eq!(out(&m, &[("i", "x1"), ("c", "1")], "v"), "x0x0");
    // The same value written over the old: nothing to merge.
    assert_eq!(out(&m, &[("i", "x1"), ("c", "0")], "v"), "0000");
}

#[test]
fn write_out_of_range_does_nothing() {
    let m = ok("comb_part");
    assert_eq!(out(&m, &[("j", "010")], "w"), "0100");
    assert_eq!(out(&m, &[("j", "101")], "w"), "0000");
    assert_eq!(out(&m, &[("j", "111")], "w"), "0000");
    // An indexed part select keeps the bits that are inside.
    assert_eq!(out(&m, &[("j", "001")], "h"), "0110");
    assert_eq!(out(&m, &[("j", "011")], "h"), "1000");
    assert_eq!(out(&m, &[("j", "110")], "h"), "0000");
}

// ---- refusals ----

#[test]
fn eqv0122_names_the_block_position() {
    let d = err("comb_latch");
    assert_eq!(*d[0].code(), EQV0122);
    assert_eq!(
        d[0].message,
        "the combinational block assigns bit 0 of `y` on some paths only, which infers a latch \
         at comb_latch.sv:2:3",
    );
}

#[test]
fn constant_parameter_conditions_select_their_branch() {
    // `BOTH` is true and `OFF` false: the first write is live, the second dead, and the
    // last `if` only overwrites. Every path assigns `y`.
    let m = ok("comb_fold_ok");
    assert_eq!(out(&m, &[("c", "0"), ("q", "0101")], "y"), "0101");
    assert_eq!(out(&m, &[("c", "1"), ("a", "0011")], "y"), "0011");
}

#[test]
fn write_under_false_parameter_condition_is_still_a_latch() {
    // Negative control: `EN` is 0, so the first write is dead and `c` alone guards `y`.
    let d = err("comb_fold_latch");
    assert_eq!(*d[0].code(), EQV0122);
    assert_eq!(
        d[0].message,
        "the combinational block assigns bit 0 of `y` on some paths only, which infers a latch \
         at comb_fold_latch.sv:4:3",
    );
}

#[test]
fn read_before_assign_is_eqv0147() {
    let d = err("comb_early");
    assert_eq!(*d[0].code(), EQV0147);
    assert!(d[0].message.contains("`z`"), "{}", d[0].message);
}

#[test]
fn star_block_and_compound_assignment() {
    let m = ok("comb_star");
    assert_eq!(out(&m, &[("a", "0011"), ("b", "0100")], "y"), "0111");
    assert_eq!(out(&m, &[("a", "0011"), ("b", "0100")], "z"), "0011");
}

// ---- definedness ----

#[test]
fn assigned_variable_is_defined_only_if_every_path_is() {
    // A conversion of `t` passes the x on: a path that assigns x makes `o` x.
    let m = ok("comb_def_ok");
    assert_eq!(out(&m, &[("c", "0"), ("a", "0110")], "o"), "0001");
    let m = ok("comb_def_x");
    assert_eq!(out(&m, &[("c", "1"), ("a", "0110")], "o"), "0110");
    assert_eq!(out(&m, &[("c", "0"), ("a", "0110")], "o"), "xxxx");
}

#[test]
fn always_latch_other_than_clock_gate_is_eqv0122() {
    let d = err("comb_latch_block");
    assert_eq!(*d[0].code(), EQV0155);
    assert!(d[0].message.contains("clock gate form"), "{}", d[0].message);
}

#[test]
fn supported_rows_name_the_statements() {
    for k in [
        "Conditional",
        "Case",
        "Block",
        "List",
        "ExpressionStatement",
    ] {
        assert!(SUPPORTED.iter().any(|c| c.name == k), "{k}");
    }
}

// ---- the index of a write, two-state targets, edge cases ----

#[test]
fn index_of_a_write_sees_the_current_value() {
    // `i = 0; v[i] = 1; i = 3;` writes v[0] (10.4.1), not v[3].
    let m = ok("comb_index");
    assert_eq!(out(&m, &[], "v"), "0001");
    // The compound form reads and writes the same element: w[1] = w[1] + 1.
    assert_eq!(out(&m, &[], "w"), "0010");
}

#[test]
fn index_read_before_assign_is_eqv0147() {
    let d = err("comb_index_early");
    assert_eq!(*d[0].code(), EQV0147);
    assert!(d[0].message.contains("`i`"), "{}", d[0].message);
}

#[test]
fn unique_case_with_one_non_constant_item() {
    let m = ok("comb_uone");
    let at = |s: &str, sl: &str| out(&m, &[("s", s), ("sl", sl), ("a", "0011")], "y");
    assert_eq!(at("01", "01"), "0011");
    assert_eq!(at("00", "01"), "xxxx");
}

#[test]
fn block_local_variable_with_initial_value_is_refused() {
    let d = err("comb_vinit");
    assert_eq!(*d[0].code(), EQV0101);
}

#[test]
fn x_condition_or_selector_into_a_two_state_variable_keeps_the_x() {
    // The branches merge (0001 and 0010 give 00xx) and the two-state variable keeps the x.
    let m = ok("comb_two_if");
    assert_eq!(out(&m, &[], "y"), "00xx");
    // The selector x1 cannot match the item 00: the default is the only candidate.
    let m = ok("comb_two_case");
    assert_eq!(out(&m, &[], "y"), "0010");
    // An index that may be x into a two-state variable merges the bits it can name (0 and 2).
    let m = ok("comb_two_idx");
    assert_eq!(out(&m, &[], "y"), "0x0x");
    // A two-state condition, a defined one and a four-state target are not refused.
    let m = ok("comb_two_ok");
    assert_eq!(out(&m, &[("a", "1")], "y"), "0001");
    assert_eq!(out(&m, &[("a", "0")], "z"), "0010");
    assert_eq!(out(&m, &[], "f"), "00xx");
}

/// `comb_if` with the body of its first procedural block wrapped in `n` more blocks.
fn nested(n: usize) -> Vec<u8> {
    fn is_proc(v: &J) -> bool {
        v.get("kind") == Some(&J::from("ProceduralBlock"))
    }
    fn find(v: &J, path: &mut Vec<String>) -> bool {
        if is_proc(v) {
            return true;
        }
        let kids: Vec<(String, &J)> = match v {
            J::Object(o) => o.iter().map(|(k, x)| (k.clone(), x)).collect(),
            J::Array(a) => a
                .iter()
                .enumerate()
                .map(|(i, x)| (i.to_string(), x))
                .collect(),
            _ => vec![],
        };
        for (k, x) in kids {
            path.push(k);
            if find(x, path) {
                return true;
            }
            path.pop();
        }
        false
    }
    let mut v: J = serde_json::from_slice(&bytes("comb_if")).unwrap();
    let mut path = Vec::new();
    assert!(find(&v, &mut path));
    let mut p = &mut v;
    for k in &path {
        p = match p {
            J::Object(o) => o.get_mut(k).unwrap(),
            J::Array(a) => &mut a[k.parse::<usize>().unwrap()],
            _ => unreachable!(),
        };
    }
    let mut inner = p["body"].clone();
    let wrapper = inner.clone();
    for _ in 0..n {
        let mut w = wrapper.clone();
        w["body"] = inner;
        inner = w;
    }
    p["body"] = inner;
    serde_json::to_vec(&v).unwrap()
}

fn map_nested(n: usize) -> Result<Model, Vec<Diagnostic>> {
    let b = nested(n);
    // Two megabytes of stack: the cap must keep the recursion inside it.
    std::thread::Builder::new()
        .stack_size(2 << 20)
        .spawn(move || {
            let (ast, _) = read(&b).unwrap();
            sc_equiv_rtl::map::map(&ast, "comb_if", None, &Rules::exact())
        })
        .unwrap()
        .join()
        .unwrap()
}

#[test]
fn statement_nesting_at_the_cap_fits_a_small_stack() {
    let m = map_nested(240).expect("240 levels map");
    verify(&m).unwrap();
    let d = map_nested(300).expect_err("300 levels");
    assert_eq!(*d[0].code(), EQV0152);
}

// ---- unread variables ----

fn noted(name: &str) -> Result<(Model, Vec<Diagnostic>), Vec<Diagnostic>> {
    let (ast, _) = read(&bytes(name)).unwrap();
    map_noted(&ast, name, None, &Rules::exact(), &MapOptions::default())
}

fn dropped_note(name: &str, var: &str, declared: &str, block: &str) {
    let (m, notes) = noted(name).unwrap_or_else(|d| panic!("{name}: {d:?}"));
    verify(&m).unwrap();
    let n: Vec<_> = notes.iter().filter(|d| *d.code() == EQV0192).collect();
    assert_eq!(n.len(), 1, "{notes:?}");
    assert_eq!(
        n[0].message,
        format!(
            "the unread variable `{var}` declared at {name}.sv:{declared} is dropped: the \
             combinational block at {name}.sv:{block} assigns it on some paths only and \
             nothing reads it"
        ),
    );
}

fn latch_error(name: &str, var: &str, block: &str) {
    let d = noted(name)
        .err()
        .unwrap_or_else(|| panic!("{name}: mapped"));
    assert_eq!(*d[0].code(), EQV0122, "{d:?}");
    assert_eq!(
        d[0].message,
        format!(
            "the combinational block assigns bit 0 of `{var}` on some paths only, which \
             infers a latch at {name}.sv:{block}"
        ),
    );
}

#[test]
fn a_latch_read_only_under_a_zero_parameter_is_dropped_with_a_note() {
    dropped_note("comb_unread_param0", "n", "6:15", "7:3");
}

#[test]
fn the_same_latch_under_a_one_parameter_is_eqv0122() {
    latch_error("comb_unread_param1", "n", "6:3");
}

#[test]
fn a_latch_read_by_an_output_is_eqv0122() {
    latch_error("comb_unread_out", "n", "3:3");
}

#[test]
fn a_latch_read_only_by_unread_variables_is_dropped() {
    dropped_note("comb_unread_chain", "p", "3:15", "5:3");
}

#[test]
fn a_latch_read_through_a_chain_that_reaches_an_output_is_eqv0122() {
    latch_error("comb_unread_chain_read", "p", "4:3");
}

#[test]
fn a_latch_read_only_by_an_unread_register_is_dropped() {
    dropped_note("comb_unread_reg", "n", "3:15", "4:3");
}

#[test]
fn a_latch_read_by_a_register_that_an_output_reads_is_eqv0122() {
    latch_error("comb_unread_reg_read", "n", "4:3");
}

#[test]
fn a_latch_read_by_a_three_state_driver_is_eqv0122() {
    latch_error("comb_unread_tri_data", "n", "4:3");
    latch_error("comb_unread_tri_en", "n", "4:3");
}

// ---- variables declared in a branch ----

#[test]
fn loop_variable_declared_in_an_x_branch_is_not_an_assigned_variable() {
    // The shape of the scoreboard flush: the loop variable `i` is two-state and local.
    let m = ok("comb_two_scope_for");
    // The condition is x: the bits where the branches differ are x.
    assert_eq!(out(&m, &[("a", "0101")], "y"), "0x0x");
}

#[test]
fn block_local_declared_in_an_x_branch_is_not_an_assigned_variable() {
    let m = ok("comb_two_scope_local");
    assert_eq!(out(&m, &[("a", "0110")], "y"), "0xx0");
}

#[test]
fn two_state_variable_declared_outside_an_x_branch_is_stored_as_two_state() {
    // `i` is converted after the branch; `y` is four-state and keeps the merge.
    let m = ok("comb_two_outer_loop");
    assert_eq!(out(&m, &[("a", "0101")], "y"), "0x0x");
}

#[test]
fn loop_variables_declared_in_the_arms_of_an_x_case_are_not_assigned_variables() {
    let m = ok("comb_two_scope_case");
    assert_eq!(out(&m, &[("a", "0101")], "y"), "xxxx");
}

#[test]
fn static_local_of_a_named_branch_block_is_stored_as_two_state() {
    // `blk.t` can be named from outside the branch, so the variable is not local to it: its
    // merged value is converted, and `y` (four-state) keeps the merge of 0 and `a`.
    let m = ok("comb_two_named_static");
    assert_eq!(out(&m, &[("a", "0110")], "y"), "0xx0");
}

// ---- event lists without edges ----

#[test]
fn an_incomplete_level_list_is_one_warning_naming_the_missing_signal() {
    let (m, notes) = noted("level_event").unwrap();
    verify(&m).unwrap();
    // `always @(a or b)` is complete; `always @(a)` reads b too.
    let n: Vec<_> = notes.iter().filter(|d| *d.code() == EQV0164).collect();
    assert_eq!(n.len(), 1, "{notes:?}");
    assert!(
        n[0].message
            .contains("block at level_event.sv:8:3 does not name `b`,"),
        "{}",
        n[0].message
    );
    assert!(!n[0].message.contains("`a`"), "{}", n[0].message);
}

#[test]
fn a_complete_level_list_and_a_star_list_give_no_note() {
    for name in ["comb_star", "ff_gate_level"] {
        let (_, notes) = noted(name).unwrap();
        assert!(
            notes.iter().all(|d| *d.code() != EQV0164),
            "{name}: {notes:?}"
        );
    }
}

#[test]
fn a_named_event_in_the_list_is_refused_and_never_a_level() {
    // A named event is a symbol the mapping refuses, so no block waits for one.
    let d = noted("level_named_event").err().unwrap();
    assert_eq!(*d[0].code(), EQV0101, "{d:?}");
    assert!(d[0].message.contains("EventType"), "{}", d[0].message);
}

#[test]
fn the_walk_of_the_body_names_the_reads_the_list_needs() {
    let (m, notes) = noted("level_reads").unwrap();
    verify(&m).unwrap();
    let n: Vec<&str> = notes
        .iter()
        .filter(|d| *d.code() == EQV0164)
        .map(|d| d.message.as_str())
        .collect();
    // The blocks that assign i and t, the type query and the concatenation target give none.
    assert_eq!(n.len(), 2, "{n:?}");
    assert!(
        n[0].contains("level_reads.sv:16:3 does not name `k`,"),
        "{n:?}"
    );
    assert!(
        n[1].contains("level_reads.sv:18:3 does not name `b`,"),
        "{n:?}"
    );
}

fn bits4(v: u32) -> String {
    format!("{:04b}", v & 0xf)
}

#[test]
fn an_automatic_local_takes_its_initial_value_at_each_entry_6_21() {
    let m = ok("comb_auto_init");
    for s in 0..4u32 {
        for a in 0..16u32 {
            let got = run(&m, &[("s", &format!("{s:02b}")), ("a", &bits4(a))]);
            let index = a.wrapping_sub(2) & 0xf;
            let y = match s {
                1 if index & 1 == 1 => 0xf,
                1 => index,
                _ => a,
            };
            assert_eq!(got["y"], bits4(y), "s = {s}, a = {a}");
            // Each iteration starts `t` from its initial value: 3a + (0 + 1 + 2) + 3.
            assert_eq!(got["z"], bits4(3 * a + 6), "a = {a}");
        }
    }
}

#[test]
fn an_automatic_initial_value_that_reads_its_variable_reads_the_default_of_its_type() {
    // The variable is fresh on entry (6.21), so it is x and not the last iteration's value.
    let m = ok("comb_auto_self");
    assert_eq!(out(&m, &[("a", "0011")], "z"), "xxxx");
}

#[test]
fn an_automatic_struct_local_takes_the_member_defaults_7_2_2() {
    let m = ok("comb_auto_struct");
    for a in 0..16u32 {
        assert_eq!(out(&m, &[("a", &bits4(a))], "y"), bits4(a + 5), "a = {a}");
    }
}

#[test]
fn a_static_local_with_an_initial_value_stays_refused() {
    let d = err("comb_static_init");
    assert_eq!(*d[0].code(), EQV0101, "{d:?}");
    assert!(d[0].message.contains("initial value"), "{}", d[0].message);
    assert!(
        d[0].message.contains("comb_static_init.sv:5:"),
        "{}",
        d[0].message
    );
}

#[test]
fn a_refused_type_names_the_position_of_its_reader() {
    let d = err("comb_type_refused");
    assert_eq!(*d[0].code(), EQV0101, "{d:?}");
    assert!(
        d[0].message.contains("UnpackedUnionType"),
        "{}",
        d[0].message
    );
    assert!(
        d[0].message.ends_with(" at comb_type_refused.sv:12:9"),
        "{}",
        d[0].message
    );
    assert!(d[0].payload.get("span").is_some(), "{:?}", d[0].payload);
}

#[test]
fn a_replication_with_a_constant_count_of_zero_is_an_empty_operand() {
    // slang types `{8 - W{1'b0}}` with W = 8 as void; it is no operand (11.4.12.1).
    let m = ok("comb_repl_zero");
    for d in [0u32, 0x5a, 0xff] {
        let dt = format!("{d:08b}");
        assert_eq!(out(&m, &[("d", &dt), ("s", "0")], "y"), dt, "y {d}");
        assert_eq!(out(&m, &[("d", &dt)], "z"), dt, "z {d}");
        let lo = format!("{:08b}", d & 0xf0);
        assert_eq!(out(&m, &[("d", &dt), ("s", "1")], "y"), lo, "y {d}");
    }
}

// ---- indices that are constants on every path, `?:` over unpacked aggregates ----

#[test]
fn a_counter_that_is_constant_on_every_path_indexes_one_element() {
    // i = 0; y[i] = d0; i++; if (A) {y[i] = d1; i++;} if (B) {...} if (A) y[i] = d2;
    let m = ok("comb_const_index");
    for (d0, d1, d2) in [(1u32, 2u32, 3u32), (15, 0, 9), (6, 6, 12)] {
        let ins = [
            ("d0", bits4(d0)),
            ("d1", bits4(d1)),
            ("d2", bits4(d2)),
            ("d3", bits4(5)),
        ];
        let ins: Vec<(&str, &str)> = ins.iter().map(|(n, s)| (*n, s.as_str())).collect();
        let want = format!("{}{}{}", bits4(d2), bits4(d1), bits4(d0));
        assert_eq!(out(&m, &ins, "yo"), want, "{d0} {d1} {d2}");
    }
}

#[test]
fn an_index_that_differs_between_paths_stays_a_computed_index() {
    // w = c ? 1 : 0; z[0] = d1; z[1] = d1; z[w] = d0.
    let m = ok("comb_const_index");
    let ins = |c: &'static str| [("c", c), ("d0", "0011"), ("d1", "0101")];
    assert_eq!(out(&m, &ins("0"), "zo"), "01010011");
    assert_eq!(out(&m, &ins("1"), "zo"), "00110101");
    // An x index merges the elements it can name.
    assert_eq!(out(&m, &ins("x"), "zo"), "0xx10xx1");
    // v = 1'bx on every path: still the rule of a computed index that may be x.
    assert_eq!(out(&m, &ins("0"), "qo"), "0xx10xx1");
}

#[test]
fn a_constant_index_outside_the_array_writes_nothing() {
    // j counts to 3 after r[0..2] are written; `if (c) r[j] = d3` writes nothing (7.4.5).
    let m = ok("comb_const_index");
    for c in ["0", "1"] {
        let ins = [
            ("c", c),
            ("d0", "0001"),
            ("d1", "0010"),
            ("d2", "0100"),
            ("d3", "1111"),
        ];
        assert_eq!(out(&m, &ins, "ro"), "010000100001", "c {c}");
    }
}

#[test]
fn cond_on_x_over_unpacked_aggregates_follows_11_4_11() {
    let m = ok("comb_cond_unpacked");
    // The condition is `c / d`: c for d = 1, x for d = 0.
    let base = |c: &'static str, a0: &'static str, b0: &'static str, e0: &'static str| {
        let (c, d) = if c == "x" { ("1", "0") } else { (c, "1") };
        [
            ("c", c),
            ("d", d),
            ("a0", a0),
            ("a1", "1100"),
            ("b0", b0),
            ("b1", "1100"),
            ("e0", e0),
            ("e1", "1111"),
            ("f0", "0001"),
            ("f1", "1111"),
        ]
    };
    // A defined condition picks an operand.
    let ins = base("1", "0011", "0101", "0110");
    assert_eq!(out(&m, &ins, "ys"), "11000011");
    assert_eq!(out(&m, &ins, "ya"), "11000011");
    assert_eq!(out(&m, &ins, "yt"), "11110110");
    let ins = base("0", "0011", "0101", "0110");
    assert_eq!(out(&m, &ins, "ys"), "11000101");
    assert_eq!(out(&m, &ins, "yt"), "11110001");
    // An x condition with equal operands gives the operand.
    let ins = base("x", "0011", "0011", "0001");
    assert_eq!(out(&m, &ins, "ys"), "11000011");
    assert_eq!(out(&m, &ins, "ya"), "11000011");
    assert_eq!(out(&m, &ins, "yt"), "11110001");
    // Operands that differ: a struct is x; an array keeps the elements that match.
    let ins = base("x", "0011", "0111", "0110");
    assert_eq!(out(&m, &ins, "ys"), "xxxxxxxx");
    assert_eq!(out(&m, &ins, "ya"), "1100xxxx");
    // A two-state struct and one with a member initial value select on `c`, never x.
    assert_eq!(out(&m, &ins, "yt"), "11110110");
    assert_eq!(out(&m, &ins, "yi"), "11000011");
    // An array of arrays combines its leaf elements; an array of structs its structs.
    assert_eq!(out(&m, &ins, "ym"), "110011001100xxxx");
    assert_eq!(out(&m, &ins, "yo2"), "11001100xxxxxxxx");
    let ins = base("x", "0011", "0011", "0110");
    assert_eq!(out(&m, &ins, "yi"), "11000011");
    assert_eq!(out(&m, &ins, "ym"), "1100110011000011");
    // Equal operands with an x bit are not logically equivalent (11.4.5): a struct is the
    // default. Array elements that are the same bit for bit, x for x, match.
    let ins = base("x", "x011", "x011", "0001");
    assert_eq!(out(&m, &ins, "ys"), "xxxxxxxx");
    assert_eq!(out(&m, &ins, "ya"), "1100x011");
    assert_eq!(out(&m, &ins, "yo2"), "110011001100x011");
    // An x does not match a known bit.
    let ins = base("x", "x011", "1011", "0001");
    assert_eq!(out(&m, &ins, "ya"), "1100xxxx");
}

#[test]
fn an_undriven_struct_reads_the_defaults_of_a_member_array_of_structs() {
    let m = ok("comb_cond_unpacked");
    assert_eq!(out(&m, &[], "yw"), "0101xxxx");
}

#[test]
fn cond_over_an_aggregate_with_a_defined_default_on_x_is_x_where_the_arms_differ() {
    // Owner point O1: an x condition gives x where the arms differ, not the member initial value
    // 4'h5 of 11.4.11 and Table 7-1.
    let m = ok("comb_cond_unpacked_def");
    let y = |c: &str, d: &str, a: &str, b: &str| {
        crate::map_array::run_flat(&m, &[("c", c), ("d", d), ("a", a), ("b", b)])
            .remove("y")
            .unwrap()
    };
    assert_eq!(y("1", "1", "0011", "1100"), "0011");
    assert_eq!(y("0", "1", "0011", "1100"), "1100");
    // c / 0 is x.
    assert_eq!(y("1", "0", "0011", "1100"), "xxxx");
    assert_eq!(y("1", "0", "0011", "0011"), "0011");
}

#[test]
fn cond_over_an_aggregate_with_a_defined_default_maps_when_no_x_source_reaches_it() {
    let m = ok("comb_cond_unpacked_def_ok");
    let y = |c: &str| {
        crate::map_array::run_flat(&m, &[("c", c), ("a", "0011"), ("b", "1100")])
            .remove("y")
            .unwrap()
    };
    assert_eq!(y("1"), "0011");
    assert_eq!(y("0"), "1100");
}

/// Nonblocking assignments in combinational blocks (10.4.2), against the table of the simulators.
#[test]
fn nonblocking_assignments_in_a_combinational_block_match_the_simulator() {
    let m = ok("comb_nb");
    assert_eq!(top(&m).latches.len(), 1);
    for name in ["comb_nb_val", "comb_nb_task"] {
        let rows = crate::map_stream::table(name, &Rules::exact());
        assert_eq!(rows, Ok(32), "{name}");
    }
}

/// A read that sees the value of the evaluation before is no combinational logic.
#[test]
fn a_read_of_a_nonblocking_variable_in_its_combinational_block_is_eqv0147() {
    for (name, what) in [("comb_nb_self", "`t`"), ("comb_nb_late", "`t`")] {
        let d = err(name);
        assert_eq!(*d[0].code(), EQV0147, "{name}: {d:?}");
        assert!(d[0].message.contains(what), "{}", d[0].message);
    }
    let d = err("comb_nb_both");
    assert_eq!(*d[0].code(), sc_equiv_rtl::codes::EQV0156, "{d:?}");
}

/// A read through an index that is a constant at its place reads its own bits only.
#[test]
fn a_read_through_a_constant_index_is_not_early() {
    let rows = crate::map_stream::table("early_index", &Rules::exact());
    assert_eq!(rows, Ok(64));
    let d = err("early_part");
    assert_eq!(*d[0].code(), EQV0147, "{d:?}");
    assert!(d[0].message.contains("bit 1 of `y`"), "{}", d[0].message);
    let d = err("early_index_sig");
    assert_eq!(*d[0].code(), EQV0147, "{d:?}");
    assert!(d[0].message.contains("`z`"), "{}", d[0].message);
}

/// Table 6-7: a bit of an automatic variable that no path wrote is x in a four-state variable and
/// 0 in a two-state one. By hand: the inverse of a permutation, and a bit written on one path.
#[test]
fn an_automatic_variable_starts_at_the_default_of_its_type() {
    let m = ok("auto_fresh");
    for v in 0..32u32 {
        let (key, at) = (v & 3, v >> 2);
        let ins = [("m", format!("{key:02b}")), ("i", format!("{at:03b}"))];
        let ins: Vec<(&str, &str)> = ins.iter().map(|(n, t)| (*n, t.as_str())).collect();
        let want = at ^ (key << 1 | key >> 1);
        assert_eq!(out(&m, &ins, "y"), format!("{want:03b}"), "{v}");
    }
    assert_eq!(out(&m, &[("a", "011")], "two"), "01");
    assert_eq!(out(&m, &[("a", "010")], "two"), "00");
    assert_eq!(out(&m, &[("a", "011")], "four"), "x1");
    assert_eq!(out(&m, &[("a", "010")], "four"), "xx");
}
