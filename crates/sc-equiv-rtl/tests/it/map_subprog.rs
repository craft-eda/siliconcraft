#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::pedantic,
    reason = "tests"
)]

//! The mapping of functions, tasks, `return`, `inside` and string literals on the recorded
//! worker output (`tests/ast/subprog_*.json`, written by `cargo xtask equiv record` from
//! `tests/rtl/subprog_*.sv`). The harness maps the design, blasts the top module with the
//! four-state rules and evaluates it on inputs given as strings of `0`, `1` and `x` (most
//! significant bit first); clocked designs are encoded with the one-clock rules.

use std::collections::BTreeMap;
use std::path::PathBuf;

use sc_api::diag::Diagnostic;
use sc_equiv_model::aig::{AigBuilder, Init, Trace, eval};
use sc_equiv_model::blast::{self, Encoding, XLit};
use sc_equiv_model::ir::{Dir, Edge, Model, Module, SigId};
use sc_equiv_model::rules::Rules;
use sc_equiv_model::seq::{ClockSpec, clock_nets_with, one_clock};
use sc_equiv_model::verify::verify;
use sc_equiv_rtl::codes::{EQV0101, EQV0124, EQV0151, EQV0157, EQV0180, EQV0182, EQV0183};
use sc_equiv_rtl::json::read;
use sc_equiv_rtl::map::subprog::SUPPORTED;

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
fn run(m: &Model, ins: &[(&str, &str)]) -> BTreeMap<String, String> {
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

fn bin(v: u32, w: usize) -> String {
    (0..w)
        .rev()
        .map(|b| if v >> b & 1 == 1 { '1' } else { '0' })
        .collect()
}

fn run_clk(m: &Model, clock: &str, steps: &[&[(&str, &str)]]) -> Vec<BTreeMap<String, String>> {
    let spec = ClockSpec::One {
        port: clock.to_owned(),
        edge: Edge::Pos,
    };
    let rules = Rules::exact();
    let nets = clock_nets_with(m, &spec, &rules).unwrap_or_else(|d| panic!("clock: {d:?}"));
    let mut b = AigBuilder::new();
    let blasted = one_clock(m, &nets, Encoding::Dual, &rules, &mut b)
        .unwrap_or_else(|d| panic!("encode: {d:?}"));
    let module = top(m);
    let outs: Vec<(String, SigId)> = module
        .ports
        .iter()
        .filter(|p| p.dir == Dir::Out)
        .map(|p| (p.name.pieces[0].prefix.clone(), p.sig))
        .collect();
    let aig = b.finish().unwrap();
    let ins: Vec<_> = module
        .ports
        .iter()
        .filter(|p| p.dir == Dir::In && p.name.pieces[0].prefix != clock)
        .collect();
    let values: Vec<Vec<bool>> = steps
        .iter()
        .map(|st| {
            let mut v = Vec::new();
            for p in &ins {
                let name = &p.name.pieces[0].prefix;
                let w = module.sigs[p.sig.index()].width as usize;
                let text = st
                    .iter()
                    .find(|(n, _)| n == name)
                    .map_or("0".repeat(w), |(_, t)| (*t).to_owned());
                assert_eq!(text.len(), w, "{name}");
                v.extend(text.chars().rev().map(|c| c == '1'));
            }
            v
        })
        .collect();
    let init: Vec<bool> = aig
        .latches()
        .iter()
        .map(|l| matches!(l.init, Init::One))
        .collect();
    let trace = Trace {
        init,
        steps: values,
    };
    trace.check_shape(&aig).unwrap();
    let ev = eval(&aig, &trace);
    (0..steps.len())
        .map(|t| {
            outs.iter()
                .map(|(n, s)| {
                    let text: String = blasted.sigs[s]
                        .iter()
                        .rev()
                        .map(|l| {
                            if ev.value(t, l.x) {
                                'x'
                            } else if ev.value(t, l.v) {
                                '1'
                            } else {
                                '0'
                            }
                        })
                        .collect();
                    (n.clone(), text)
                })
                .collect()
        })
        .collect()
}

fn col(got: &[BTreeMap<String, String>], out: &str) -> Vec<String> {
    got.iter().map(|s| s[out].clone()).collect()
}

fn msgs(d: &[Diagnostic]) -> String {
    d.iter()
        .map(|d| format!("{}: {}", d.code().as_str(), d.message))
        .collect::<Vec<_>>()
        .join("; ")
}

fn v(ins: &[(&str, u32, usize)]) -> Vec<(String, String)> {
    ins.iter()
        .map(|(n, x, w)| ((*n).to_owned(), bin(*x, *w)))
        .collect()
}

/// `out(m, ins, name)` with owned input strings.
fn eval1(m: &Model, ins: &[(String, String)], name: &str) -> String {
    let refs: Vec<(&str, &str)> = ins.iter().map(|(n, s)| (n.as_str(), s.as_str())).collect();
    out(m, &refs, name)
}

// ---- functions and tasks ----

#[test]
fn function_inlined() {
    let m = ok("subprog_func");
    for a in 0..16u32 {
        for b in 0..16u32 {
            let ins = v(&[("a", a, 4), ("b", b, 4)]);
            assert_eq!(eval1(&m, &ins, "y"), bin((a + 1) & 15, 4), "y {a} {b}");
            assert_eq!(eval1(&m, &ins, "z"), bin((b + 2) & 15, 4), "z {a} {b}");
            assert_eq!(eval1(&m, &ins, "w"), bin(a.max(b), 4), "w {a} {b}");
        }
    }
}

#[test]
fn a_call_with_an_empty_argument_list_is_inlined() {
    let m = ok("subprog_no_args");
    assert_eq!(out(&m, &[("a", "0110")], "y"), "1001");
    assert_eq!(out(&m, &[("a", "01x0")], "y"), "10x1");
}

#[test]
fn nested_call_arguments_are_inlined_inside_out() {
    // z = add1(add1(b)) is b + 2: the inner call is an argument of the outer one.
    let m = ok("subprog_func");
    assert_eq!(out(&m, &[("b", "1110")], "z"), "0000");
}

#[test]
fn return_under_a_condition_that_may_be_x() {
    // `pick` returns p under p > q and q otherwise. With an x operand the comparison is x and
    // the result merges the two paths: the bits p and q agree on stay known.
    let m = ok("subprog_func");
    assert_eq!(out(&m, &[("a", "010x"), ("b", "0100")], "w"), "010x");
}

#[test]
fn output_argument_written_back() {
    let m = ok("subprog_task");
    for x in [0u32, 1, 7, 9, 15] {
        for y in [0u32, 2, 8, 15] {
            let ins = v(&[("x", x, 4), ("y", y, 4)]);
            assert_eq!(eval1(&m, &ins, "s"), bin((x + y) & 15, 4), "s {x} {y}");
            assert_eq!(
                eval1(&m, &ins, "d"),
                bin(x.wrapping_sub(y) & 15, 4),
                "d {x} {y}"
            );
        }
    }
}

#[test]
fn inout_argument_is_read_and_written_back() {
    // bump(t) twice on t = x.
    let m = ok("subprog_task");
    for x in 0..16u32 {
        let ins = v(&[("x", x, 4)]);
        assert_eq!(eval1(&m, &ins, "io"), bin((x + 2) & 15, 4), "io {x}");
    }
}

#[test]
fn automatic_local_per_call() {
    // The initialiser `t = 3` of an automatic local runs in each call: two calls in one
    // expression both start from 3.
    let m = ok("subprog_task");
    for x in 0..16u32 {
        for y in [0u32, 5, 12] {
            let ins = v(&[("x", x, 4), ("y", y, 4)]);
            assert_eq!(
                eval1(&m, &ins, "loc"),
                bin(((x + 3) ^ (y + 3)) & 15, 4),
                "loc {x} {y}"
            );
        }
    }
}

#[test]
fn static_variables_written_before_read_inline_fresh() {
    // The frontend rule, which is the narrower form of 13.3.1: a static function whose
    // variables are written before they are read is the same as an automatic one. Two calls in
    // one block: the second does not see the first.
    let m = ok("subprog_static");
    for a in 0..16u32 {
        let ain = bin(a, 4);
        let got = run_clk(&m, "clk", &[&[("a", &ain), ("rst", "1")]]);
        assert_eq!(col(&got, "p")[0], bin((a + 1) & 15, 4), "p {a}");
        assert_eq!(col(&got, "t")[0], bin((a + 2) & 15, 4), "t {a}");
    }
}

#[test]
fn static_function_in_three_contexts() {
    // The same static function from an always_comb (p), a continuous assignment (r) and an
    // always_ff (q).
    let m = ok("subprog_static");
    for b in 0..16u32 {
        let bin_ = bin(b, 4);
        let got = run_clk(&m, "clk", &[&[("b", &bin_), ("rst", "1")]]);
        assert_eq!(col(&got, "r")[0], bin((b + 1) & 15, 4), "r {b}");
    }
}

#[test]
fn static_call_in_ff_leaves_q_the_only_register() {
    // The static variable of the call is a temporary of the block; q is the register.
    let m = ok("subprog_static");
    assert_eq!(top(&m).regs.len(), 1, "q is the only register");
    // q <= inc(q): reset, then it counts.
    let steps: Vec<&[(&str, &str)]> = vec![&[("rst", "1")], &[], &[], &[], &[]];
    let got = run_clk(&m, "clk", &steps);
    let q = col(&got, "q");
    let n: Vec<u32> = q
        .iter()
        .map(|s| u32::from_str_radix(s, 2).unwrap_or(99))
        .collect();
    assert!(n[2] < 16, "{q:?}");
    for w in n[2..].windows(2) {
        assert_eq!(w[1], (w[0] + 1) & 15, "q counts: {q:?}");
    }
}

#[test]
fn static_variable_read_before_write_is_eqv0124() {
    let d = err("subprog_static_state");
    assert_eq!(d[0].code(), EQV0124, "{}", msgs(&d));
}

#[test]
fn function_writing_module_variable_is_eqv0124() {
    let d = err("subprog_modvar");
    assert_eq!(d[0].code(), EQV0124, "{}", msgs(&d));
}

#[test]
fn ref_argument_is_eqv0124() {
    let d = err("subprog_ref");
    assert_eq!(d[0].code(), EQV0124, "{}", msgs(&d));
}

#[test]
fn task_with_timing_is_eqv0124() {
    let d = err("subprog_timing");
    assert_eq!(d[0].code(), EQV0124, "{}", msgs(&d));
}

// ---- package functions, return, constant calls ----

#[test]
fn package_function_with_loop() {
    let m = ok("subprog_pkg");
    for a in 0..16u32 {
        let r = (0..4).fold(0u32, |acc, i| acc | ((a >> (3 - i)) & 1) << i);
        assert_eq!(out(&m, &[("a", &bin(a, 4))], "r"), bin(r, 4), "rev {a}");
    }
}

#[test]
fn return_inside_a_loop_under_a_dynamic_condition() {
    let m = ok("subprog_pkg");
    for val in [0u32, 1, 0x80, 0x24, 0xff, 0x10] {
        let want = (0..8).find(|i| val >> i & 1 == 1).unwrap_or(15);
        assert_eq!(
            out(&m, &[("v", &bin(val, 8))], "f"),
            bin(want, 4),
            "first_set {val:x}"
        );
    }
}

#[test]
fn return_in_a_loop_under_an_x_condition_merges_the_paths() {
    // v[2] is x: the first set bit is 2 or 3, 0010 or 0011.
    let m = ok("subprog_pkg");
    assert_eq!(out(&m, &[("v", "00001x00")], "f"), "001x");
    // No bit set: 15.
    assert_eq!(out(&m, &[("v", "00000000")], "f"), "1111");
}

#[test]
fn return_in_a_nested_block_with_defined_conditions() {
    let m = ok("subprog_nested_ret");
    assert_eq!(
        out(&m, &[("a", "1"), ("b", "1"), ("x", "0101")], "y"),
        "0001"
    );
    assert_eq!(
        out(&m, &[("a", "1"), ("b", "0"), ("x", "0101")], "y"),
        "0101"
    );
    assert_eq!(
        out(&m, &[("a", "0"), ("b", "1"), ("x", "0101")], "y"),
        "0101"
    );
}

#[test]
fn return_in_a_nested_block_under_an_x_able_condition_is_eqv0182() {
    let d = err("subprog_nested_ret_x");
    assert_eq!(d[0].code(), EQV0182, "{}", msgs(&d));
}

#[test]
fn return_in_both_branches_merges_an_x_condition() {
    let m = ok("subprog_pkg");
    assert_eq!(
        out(&m, &[("a", "0101"), ("b", "0100"), ("c", "x")], "s"),
        "010x"
    );
    assert_eq!(
        out(&m, &[("a", "0101"), ("b", "0100"), ("c", "1")], "s"),
        "0101"
    );
    assert_eq!(
        out(&m, &[("a", "0101"), ("b", "0100"), ("c", "0")], "s"),
        "0100"
    );
}

#[test]
fn clog2_of_an_argument_known_at_the_call() {
    let m = ok("subprog_pkg");
    assert_eq!(out(&m, &[], "l"), "0011");
}

#[test]
fn clog2_of_a_dynamic_argument_is_eqv0157() {
    let d = err("subprog_clog_dyn");
    assert_eq!(d[0].code(), EQV0157, "{}", msgs(&d));
}

#[test]
fn recursion_bounded_by_constants_is_inlined() {
    // fact(4) = 24.
    let m = ok("subprog_pkg");
    assert_eq!(out(&m, &[], "k"), "00011000");
}

#[test]
fn recursion_not_bounded_by_constants_is_eqv0180() {
    let d = err("subprog_recur");
    assert_eq!(d[0].code(), EQV0180, "{}", msgs(&d));
}

// ---- inside and string literals ----

#[test]
fn inside_values_and_ranges() {
    let m = ok("subprog_inside");
    for a in 0..16u32 {
        for b in [0u32, 6, 13] {
            let ins = v(&[("a", a, 4), ("b", b, 4)]);
            let want_v = [1, 3, 8, 9, 10].contains(&a);
            assert_eq!(
                eval1(&m, &ins, "v"),
                if want_v { "1" } else { "0" },
                "v {a}"
            );
            // r: a == b, or 5 <= a <= 7 (the bounds are signals and constants).
            let want_r = a == b || (5..=7).contains(&a);
            assert_eq!(
                eval1(&m, &ins, "r"),
                if want_r { "1" } else { "0" },
                "r {a} {b}"
            );
            let want_n = ![2, 4].contains(&a);
            assert_eq!(
                eval1(&m, &ins, "n"),
                if want_n { "1" } else { "0" },
                "n {a}"
            );
        }
    }
}

#[test]
fn inside_wildcard_bits_of_a_constant_member() {
    // 4'b1x0z: bit 3 must be 1 and bit 1 must be 0; bits 2 and 0 match anything.
    let m = ok("subprog_inside");
    for a in 0..16u32 {
        let want = a >> 3 & 1 == 1 && a >> 1 & 1 == 0;
        assert_eq!(
            out(&m, &[("a", &bin(a, 4))], "w"),
            if want { "1" } else { "0" },
            "w {a}"
        );
    }
}

#[test]
fn inside_x_on_the_left_is_x_unless_decided() {
    let m = ok("subprog_inside");
    // Bits 3 and 1 decide: a definite mismatch is 0 although other bits are x.
    assert_eq!(out(&m, &[("a", "0x1x")], "w"), "0");
    assert_eq!(out(&m, &[("a", "1x0x")], "w"), "1");
    // An x on a deciding bit is x.
    assert_eq!(out(&m, &[("a", "x000")], "w"), "x");
    assert_eq!(out(&m, &[("a", "x000")], "v"), "x");
    // 0x11 may be 0011, a member: x. 1x1x differs from 2 and 4 in bit 3 or bit 1: not inside.
    assert_eq!(out(&m, &[("a", "0x11")], "v"), "x");
    assert_eq!(out(&m, &[("a", "1x1x")], "n"), "1");
}

#[test]
fn inside_signed_range() {
    let m = ok("subprog_inside");
    for a in 0..16u32 {
        let sa = if a >= 8 { a as i32 - 16 } else { a as i32 };
        let want = (-2..=2).contains(&sa);
        assert_eq!(
            out(&m, &[("a", &bin(a, 4))], "s"),
            if want { "1" } else { "0" },
            "s {sa}"
        );
    }
}

#[test]
fn string_literal_is_eight_bits_per_character() {
    let m = ok("subprog_string");
    assert_eq!(out(&m, &[], "s"), bin(0x78_79_7a, 24));
    assert_eq!(out(&m, &[("a", &bin(0x4142, 16))], "m"), "1");
    assert_eq!(out(&m, &[("a", &bin(0x4143, 16))], "m"), "0");
}

#[test]
fn supported_rows_are_the_subroutine_kinds() {
    let names: Vec<_> = SUPPORTED.iter().map(|c| c.name).collect();
    for n in [
        "Subroutine",
        "FormalArgument",
        "Return",
        "Function",
        "Task",
        "InOut",
        "Inside",
        "StringLiteral",
    ] {
        assert!(names.contains(&n), "{n}");
    }
}

#[test]
fn deep_recursion_fits_a_small_stack() {
    // 30 nested calls on a 2 MiB stack, each ended by a constant.
    let h = std::thread::Builder::new()
        .stack_size(2 << 20)
        .spawn(|| {
            let m = ok("subprog_depth");
            assert_eq!(out(&m, &[("a", "00000011")], "y"), "00100001");
        })
        .unwrap();
    h.join().unwrap();
}

#[test]
fn recursion_deeper_than_the_cap_is_eqv0180() {
    let d = err("subprog_toodeep");
    assert_eq!(d[0].code(), EQV0180, "{}", msgs(&d));
    assert!(d[0].message.contains("33 calls deep"), "{}", msgs(&d));
}

#[test]
fn non_constant_inside_member_that_may_be_x_is_refused() {
    let d = err("subprog_inside_x");
    assert_eq!(d[0].code(), EQV0101, "{}", msgs(&d));
    assert!(d[0].message.contains("inside"), "{}", msgs(&d));
}

#[test]
fn static_result_not_assigned_on_every_path_is_eqv0124() {
    let d = err("subprog_static_result");
    assert_eq!(d[0].code(), EQV0124, "{}", msgs(&d));
    assert!(d[0].message.contains("g"), "{}", msgs(&d));
}

#[test]
fn recursive_call_of_a_static_function_is_eqv0124() {
    let d = err("subprog_static_recur");
    assert_eq!(d[0].code(), EQV0124, "{}", msgs(&d));
    assert!(d[0].message.contains("recursively"), "{}", msgs(&d));
}

#[test]
fn task_output_in_a_clocked_block_is_a_blocking_write() {
    let m = ok("subprog_ff_task");
    assert!(!top(&m).regs.is_empty());
    let steps: Vec<&[(&str, &str)]> = vec![
        &[("rst", "1"), ("x", "0011")],
        &[("rst", "0"), ("x", "0011")],
        &[("rst", "0"), ("x", "0101")],
    ];
    let got = run_clk(&m, "clk", &steps);
    let q = col(&got, "q");
    assert_eq!(q[2], "0110", "{q:?}");
}

#[test]
fn a_call_that_inlines_too_many_bodies_is_eqv0183() {
    let d = err("subprog_fib");
    assert_eq!(d[0].code(), EQV0183, "{}", msgs(&d));
}

#[test]
fn two_state_output_after_a_return_under_an_x_condition_is_eqv0151() {
    let d = err("subprog_ret_bit");
    assert_eq!(d[0].code(), EQV0151, "{}", msgs(&d));
    assert!(
        d[0].message.contains("`y`") || d[0].message.contains("`o`"),
        "{}",
        msgs(&d)
    );
    assert!(
        d[0].message.contains(" at subprog_ret_bit.sv:"),
        "{}",
        msgs(&d)
    );
}

#[test]
fn four_state_output_after_a_return_under_an_x_condition_merges() {
    let m = ok("subprog_ret_out");
    assert_eq!(out(&m, &[("e", "x")], "y"), "01x1");
    assert_eq!(out(&m, &[("e", "1")], "y"), "0101");
    assert_eq!(out(&m, &[("e", "0")], "y"), "0111");
}

#[test]
fn returned_arms_at_two_depths_merge_under_x_conditions() {
    let m = ok("subprog_ret_out");
    // a = x: 1 or the rest; b = x: 2 or w. merge(1, merge(2, 3)) = 00xx.
    let ins = [("a", "x"), ("b", "x"), ("v", "0011")];
    assert_eq!(out(&m, &ins, "z"), "00xx");
    assert_eq!(
        out(&m, &[("a", "x"), ("b", "0"), ("v", "0001")], "z"),
        "0001"
    );
    assert_eq!(
        out(&m, &[("a", "0"), ("b", "x"), ("v", "0010")], "z"),
        "0010"
    );
    assert_eq!(
        out(&m, &[("a", "1"), ("b", "x"), ("v", "0010")], "z"),
        "0001"
    );
}

#[test]
fn the_budget_counts_the_calls_of_the_arguments_of_one_call() {
    let d = err("subprog_budget_args");
    assert_eq!(d[0].code(), EQV0183, "{}", msgs(&d));
}
