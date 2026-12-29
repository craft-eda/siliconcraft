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
use sc_equiv_rtl::codes::{EQV0101, EQV0122, EQV0124, EQV0147, EQV0157, EQV0180, EQV0182, EQV0183};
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
    run_with(m, ins, &Rules::exact())
}

fn run_with(m: &Model, ins: &[(&str, &str)], rules: &Rules) -> BTreeMap<String, String> {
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
    let b = blast::comb(module, Encoding::Dual, rules, &mut aig, &inputs, false)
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

pub(crate) fn run_clk(
    m: &Model,
    clock: &str,
    steps: &[&[(&str, &str)]],
) -> Vec<BTreeMap<String, String>> {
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

/// A call that is a statement writes variables of the module in order (13.3, 13.4.1): under a `case` and
/// an `if`, before and after writes of the block, inside another call, in front of a `return`, and as
/// the only statement of its block.
#[test]
fn a_call_as_a_statement_writes_variables_of_the_module_in_order() {
    let rules = Rules::exact();
    assert_eq!(crate::map_stream::table("subprog_effect", &rules), Ok(128));
    // An x condition merges the paths with and without the call.
    let m = ok("subprog_effect");
    let ins = [("s", "0x"), ("a", "1000"), ("en", "1")];
    let v = crate::map_comb::run(&m, &ins);
    assert_eq!((v["d"].as_str(), v["load"].as_str()), ("1001", "x"));
}

#[test]
fn mutation_call_drops_writes_is_caught() {
    let rules = Rules::mutated(sc_equiv_model::rules::Mutation::CallDropsWrites);
    let e = crate::map_stream::table("subprog_effect", &rules).unwrap_err();
    assert!(e.contains(" is "), "{e}");
}

#[test]
fn a_call_that_writes_on_some_paths_only_is_a_latch() {
    let d = err("subprog_effect_latch");
    assert_eq!(d[0].code(), EQV0122, "{}", msgs(&d));
    assert!(d[0].message.contains("bit 0 of `y`"), "{}", msgs(&d));
}

#[test]
fn a_call_that_reads_a_variable_before_it_writes_it_is_eqv0147() {
    let d = err("subprog_effect_early");
    assert_eq!(d[0].code(), EQV0147, "{}", msgs(&d));
    assert!(d[0].message.contains("bit 0 of `y`"), "{}", msgs(&d));
}

/// In a clocked block of blocking assignments the variable is a register, which the call reads and
/// writes (9.4.2, 10.4.1).
#[test]
fn a_call_in_a_clocked_block_reads_and_writes_the_register() {
    let m = ok("subprog_effect_ff");
    let steps: Vec<&[(&str, &str)]> = vec![
        &[("rst", "1")],
        &[("en", "1")],
        &[("en", "1")],
        &[],
        &[("en", "1")],
        &[],
    ];
    let q = col(&run_clk(&m, "clk", &steps), "q");
    assert_eq!(q[1..], ["000", "010", "100", "100", "110"], "{q:?}");
}

/// Among nonblocking assignments a side effect stays refused.
#[test]
fn a_side_effect_beside_nonblocking_assignments_is_eqv0124() {
    let d = err("subprog_effect_nb");
    assert_eq!(d[0].code(), EQV0124, "{}", msgs(&d));
    assert!(
        d[0].message.contains("writes the variable `t`"),
        "{}",
        msgs(&d)
    );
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
    // One position: the one the mapping appends, not a second one in the text.
    assert!(
        d[0].message.matches(".sv:").count() == 1 && !d[0].message.contains("line "),
        "{}",
        d[0].message
    );
}

#[test]
fn two_state_output_after_a_return_under_an_x_condition_merges() {
    let m = ok("subprog_ret_bit");
    // c = a ? b : x. A condition that may be x merges the paths: 0 (returned) and 1.
    assert_eq!(out(&m, &[("a", "0"), ("b", "0")], "y"), "x");
    assert_eq!(out(&m, &[("a", "1"), ("b", "1")], "y"), "0");
    assert_eq!(out(&m, &[("a", "1"), ("b", "0")], "y"), "1");
}

#[test]
fn two_state_result_returned_under_conditions_no_x_source_reaches_maps() {
    // `v` is an instance output (not locally free of x) that no x source reaches.
    let m = ok("subprog_ret_fn");
    let y = |len: &str, lim: &str, w: &str| {
        crate::map_array::run_flat(&m, &[("len", len), ("lim", lim), ("w", w)])
            .remove("y")
            .unwrap()
    };
    assert_eq!(y("0101", "0011", "1"), "0", "l >= m returns 1");
    assert_eq!(y("0001", "0011", "1"), "1", "v returns 0");
    assert_eq!(y("0001", "0011", "0"), "1", "l <= 2 returns 0");
    assert_eq!(y("0011", "0100", "0"), "0", "l > 2 returns 1");
}

#[test]
fn two_state_result_returned_under_a_condition_that_may_be_x_merges() {
    let m = ok("subprog_ret_fn_x");
    let y = |len: &str, lim: &str, w: &str| {
        crate::map_array::run_flat(&m, &[("len", len), ("lim", lim), ("w", w)])
            .remove("y")
            .unwrap()
    };
    // w = 0 makes the inner condition x. l >= m returns 1 on every path: y = 0.
    assert_eq!(y("0101", "0011", "0"), "0");
    // Both paths return 0: the merge is 0 and y = 1.
    assert_eq!(y("0001", "0011", "0"), "1");
    // The paths return 0 and 1: x.
    assert_eq!(y("0011", "0100", "0"), "x");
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

// ---- a return in the items of a case whose selector may be x ----

/// Every value a text of `0`, `1` and `x` can take, as numbers.
fn concretes(text: &str) -> Vec<u32> {
    let mut all = vec![0u32];
    for c in text.chars() {
        all = all
            .iter()
            .flat_map(|v| match c {
                '0' => vec![v << 1],
                '1' => vec![(v << 1) | 1],
                _ => vec![v << 1, (v << 1) | 1],
            })
            .collect();
    }
    all
}

/// The merge of the values: a bit they agree on keeps its value, the others are `x`, also for a
/// two-state result.
fn merged(values: &[u32]) -> String {
    (0..4)
        .rev()
        .map(|b| {
            let ones = values.iter().filter(|v| (*v >> b) & 1 == 1).count();
            if ones == values.len() {
                '1'
            } else if ones == 0 {
                '0'
            } else {
                'x'
            }
        })
        .collect()
}

fn be_gen(a: u32, sz: u32) -> u32 {
    match (sz, a) {
        (2, _) => 0b1111,
        (1, 0) => 0b0011,
        (1, 1) => 0b0110,
        (1, 2) => 0b1100,
        (0, 0) => 0b0001,
        (0, 1) => 0b0010,
        (0, 2) => 0b0100,
        (0, 3) => 0b1000,
        _ => 0,
    }
}

fn fz(s: u32) -> u32 {
    match s {
        4..=7 => 1,
        2 | 3 => 2,
        _ => 3,
    }
}

fn fu(s: u32) -> u32 {
    match s {
        0 => 1,
        1 => 9,
        _ => 7,
    }
}

fn fa(s: u32) -> u32 {
    match s {
        0 => 1,
        1 => 7,
        _ => 6,
    }
}

fn fi(s: u32, t: u32) -> u32 {
    match (s, t) {
        (0, 0) => 2,
        (0, 1) => 3,
        (1, _) => 4,
        _ => 8,
    }
}

fn fb(s: u32) -> u32 {
    match s {
        0 => 1,
        1 => 2,
        _ => 3,
    }
}

/// The input texts for an input of `text` (`0`, `1`, `x`): its value bits and its mask.
fn vm(text: &str) -> (String, String) {
    (
        text.replace('x', "0"),
        text.chars()
            .map(|c| if c == 'x' { '1' } else { '0' })
            .collect(),
    )
}

#[test]
fn a_return_in_case_items_under_an_x_selector_merges_every_path() {
    let m = ok("subprog_case_ret");
    let two = ["00", "01", "10", "11", "0x", "1x", "x0", "x1", "xx"];
    for sz in two {
        for ad in two {
            let (sv, sm) = vm(sz);
            let (av, am) = vm(ad);
            let ins = [
                ("size_i", sv.as_str()),
                ("size_m", sm.as_str()),
                ("addr_i", av.as_str()),
                ("addr_m", am.as_str()),
            ];
            let all = |f: &dyn Fn(u32, u32) -> u32| -> Vec<u32> {
                let mut r = Vec::new();
                for s in concretes(sz) {
                    for a in concretes(ad) {
                        r.push(f(s, a));
                    }
                }
                r
            };
            // The ariane shape: nested cases, a `default` that does nothing, a return after.
            let want = merged(&all(&|s, a| be_gen(a, s)));
            assert_eq!(out(&m, &ins, "y_be"), want, "be_gen size {sz} addr {ad}");
            let want = merged(&all(&fi));
            assert_eq!(out(&m, &ins, "y_inner"), want, "fi {sz} {ad}");
        }
        let (vv, vmk) = vm(sz);
        let ins = [("v_i", vv.as_str()), ("v_m", vmk.as_str())];
        let vs = concretes(sz);
        let w = |f: &dyn Fn(u32) -> u32| merged(&vs.iter().map(|v| f(*v)).collect::<Vec<_>>());
        assert_eq!(out(&m, &ins, "y_un"), w(&fu), "fu {sz}");
        assert_eq!(out(&m, &ins, "y_after"), w(&fa), "fa {sz}");
        assert_eq!(out(&m, &ins, "y_two"), w(&fb), "fb {sz}");
    }
    for z in [
        "000", "001", "010", "011", "100", "111", "0xx", "x1x", "1xx", "xxx", "x00", "01x",
    ] {
        let (zv, zm) = vm(z);
        let ins = [("z_i", zv.as_str()), ("z_m", zm.as_str())];
        let vs = concretes(z);
        let want = merged(&vs.iter().map(|v| fz(*v)).collect::<Vec<_>>());
        assert_eq!(out(&m, &ins, "y_cz"), want, "fz {z}");
    }
}

#[test]
fn the_statements_after_a_case_on_a_defined_selector_run_once() {
    let m = ok("subprog_case_ret");
    for (s, a, want) in [("00", 5u32, 0u32), ("01", 5, 6), ("10", 5, 5), ("11", 9, 9)] {
        let (at, st) = (bin(a, 4), s);
        let ins = [("v_i", st), ("a_i", at.as_str())];
        assert_eq!(out(&m, &ins, "y_dsel"), bin(want, 4), "s = {s}, a = {a}");
    }
}

#[test]
fn eqv0182_names_the_line_and_column_and_carries_the_position() {
    let d = err("subprog_nested_ret_x");
    assert_eq!(d[0].code(), EQV0182, "{}", msgs(&d));
    assert!(
        d[0].message.ends_with("at subprog_nested_ret_x.sv:12:5"),
        "{}",
        d[0].message
    );
    assert!(d[0].payload.get("span").is_some(), "{:?}", d[0].payload);
}

#[test]
fn return_and_break_under_signals_in_one_loop() {
    // `if (rv[i]) return i; if (bw[i]) break;` then `return 7`.
    let m = ok("subprog_loop_ret_break");
    let bin = |n: u32, k: usize| -> String {
        (0..k)
            .rev()
            .map(|b| if n >> b & 1 == 1 { '1' } else { '0' })
            .collect()
    };
    for x in 0u32..256 {
        let (v, w) = (x & 0xf, x >> 4);
        let mut want = 7;
        for i in 0..4 {
            if v >> i & 1 == 1 {
                want = i;
                break;
            }
            if w >> i & 1 == 1 {
                break;
            }
        }
        let ins = [("v", bin(v, 4)), ("w", bin(w, 4))];
        let ins: Vec<(&str, &str)> = ins.iter().map(|(n, s)| (*n, s.as_str())).collect();
        assert_eq!(out(&m, &ins, "y"), bin(want, 3), "v {v:04b} w {w:04b}");
    }
}

#[test]
fn a_void_function_as_a_statement_copies_its_outputs() {
    // merge(y, b, o, n, m): y takes n where m is 1 and o elsewhere, b = m | o (13.4, 13.5).
    let m = ok("subprog_void");
    for (o, n, be) in [
        (0u32, 15u32, 0b0101u32),
        (5, 10, 0b1111),
        (10, 3, 0),
        (12, 3, 0b0011),
    ] {
        let (os, ns, bs) = (bin(o, 4), bin(n, 4), bin(be, 4));
        let ins = [("o", os.as_str()), ("n", ns.as_str()), ("m", bs.as_str())];
        let y = (n & be) | (o & !be & 15);
        assert_eq!(out(&m, &ins, "y"), bin(y, 4), "y {o} {n} {be}");
        assert_eq!(out(&m, &ins, "b"), bin(be | o, 4), "b {o} {n} {be}");
    }
}
