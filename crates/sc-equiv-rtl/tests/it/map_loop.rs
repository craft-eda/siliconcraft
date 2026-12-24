#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::pedantic,
    reason = "tests"
)]

//! The mapping of loops on the recorded worker output (`tests/ast/loop_*.json`, written by
//! `cargo xtask equiv record` from `tests/rtl/loop_*.sv`).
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
use sc_equiv_rtl::codes::{EQV0123, EQV0127};
use sc_equiv_rtl::json::read;
use sc_equiv_rtl::map::{MapOptions, map_with as map_opts};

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

fn err_with(name: &str, cap: u32) -> Vec<Diagnostic> {
    let (ast, _) = read(&bytes(name)).unwrap();
    map_opts(
        &ast,
        name,
        None,
        &Rules::exact(),
        &MapOptions {
            unroll_cap: cap,
            ..MapOptions::default()
        },
    )
    .expect_err(name)
}

fn bin(v: u32, w: usize) -> String {
    (0..w)
        .rev()
        .map(|b| if v >> b & 1 == 1 { '1' } else { '0' })
        .collect()
}

#[test]
fn loop_unrolled() {
    let m = ok("loop_unrolled");
    for a in [0u32, 0x5a, 0xff, 0x13] {
        let ins = [("a", bin(a, 8))];
        let ins: Vec<(&str, &str)> = ins.iter().map(|(n, v)| (*n, v.as_str())).collect();
        // y[i] = a[i] ^ a[i+4] for i < 4; the upper bits stay 0.
        assert_eq!(out(&m, &ins, "y"), bin((a ^ (a >> 4)) & 0xf, 8), "y {a:x}");
        // while (j < 3): z[j] = a[j].
        assert_eq!(out(&m, &ins, "z"), bin(a & 7, 8), "z {a:x}");
        // repeat (2): r = r + 1.
        assert_eq!(out(&m, &ins, "r"), bin((a + 2) & 0xff, 8), "r {a:x}");
    }
}

#[test]
fn loop_selects_are_static() {
    // The index of an unrolled loop is a constant: no dynamic slice is built.
    use sc_equiv_model::ir::Op;
    let m = ok("loop_unrolled");
    assert!(
        !top(&m)
            .nodes
            .iter()
            .any(|n| matches!(n.op, Op::DynSlice { .. })),
        "dynamic slice in an unrolled loop"
    );
}

#[test]
fn nested_loop_unrolled() {
    let m = ok("loop_nested");
    let a = bin(0b1000_0100_0010_0001, 16);
    assert_eq!(out(&m, &[("a", &a)], "y"), "1111");
    let a = bin(0b0111_1011_1101_1110, 16);
    assert_eq!(out(&m, &[("a", &a)], "y"), "0000");
}

#[test]
fn packed_foreach_unrolled() {
    let m = ok("loop_foreach");
    // m runs 7 down to 0; m == 6 is skipped; the loop stops at m == 3: only bits 7 and 5, 4
    // are written before the break.
    assert_eq!(out(&m, &[("a", "11111111")], "v"), "10110000");
}

#[test]
fn break_with_constant_control() {
    let m = ok("loop_foreach");
    assert_eq!(out(&m, &[("a", "11111111")], "w"), "00011111");
}

#[test]
fn do_while_unrolled() {
    // The body runs once although the condition is false at once.
    let m = ok("loop_dowhile");
    assert_eq!(out(&m, &[("a", "0100")], "w"), "0101");
}

#[test]
fn a_repeat_count_or_a_condition_without_a_known_variable_is_eqv0123() {
    let d = err("loop_nonconst");
    assert_eq!(d[0].code(), EQV0123, "{d:?}");
    assert!(d[0].message.contains("the count of the repeat"), "{d:?}");
    assert!(
        d[0].message.ends_with("at loop_nonconst.sv:5:13"),
        "{}",
        d[0].message
    );
    let d = err("loop_rt_return_ctl");
    assert_eq!(d[0].code(), EQV0123, "{d:?}");
    let d = err("loop_rt_start");
    assert_eq!(d[0].code(), EQV0123, "{d:?}");
    assert!(
        d[0].message.contains("the condition of the loop")
            && d[0].message.ends_with("at loop_rt_start.sv:5:27"),
        "{}",
        d[0].message
    );
}

/// `for`, `while` and `do ... while` on a condition that reads a signal, against the table of the
/// simulators: the width of a signal, a constant beside `&&`, a flag of the body, nested loops,
/// jumps, a case arm and a clocked block.
#[test]
fn a_condition_that_reads_a_signal_matches_the_simulator() {
    for name in ["loop_rt", "loop_rt_while", "loop_rt_return"] {
        let rows = crate::map_stream::table(name, &Rules::exact());
        assert_eq!(rows, Ok(64), "{name}");
    }
}

/// By hand from 11.5.1. Verilator 5.048 writes such a bit at a wrapped index, Icarus Verilog 13.0
/// writes nothing.
#[test]
fn an_iteration_past_the_end_of_the_vector_writes_nothing() {
    let m = ok("loop_rt_past");
    let s = 0b1011_0110_1110_0110u32;
    for h in 0..8u32 {
        let got = run(&m, &[("h", &bin(h, 3)), ("s", &bin(s, 16))]);
        let mask = (1u32 << (2 * (h + 1))) - 1;
        assert_eq!(got["y"], bin(s & mask & 0x1f, 5), "h = {h}");
        assert_eq!(got["z"], bin(!s & ((1 << (h + 1)) - 1) & 0xf, 4), "h = {h}");
    }
}

#[test]
fn an_iteration_past_the_end_under_an_x_condition_writes_nothing() {
    let m = ok("loop_rt_past_x");
    let got = run(&m, &[("en", "0"), ("b", "00")]);
    // Every bound writes 1 to both elements of `z`; `y[4]` is written by iteration 2 only,
    // and iteration 3 is past the end.
    assert_eq!(got["z"], "11");
    assert_eq!(got["y"], "11111");
    let got = run(&m, &[("en", "1"), ("b", "11")]);
    assert_eq!((&*got["z"], &*got["y"]), ("11", "11111"));
}

/// The condition is the `if` of a `break`: an x merges the paths. By hand: `h` is x, so
/// iterations 0 and 1 may run and iteration 2 (`2 <= 'bx` of one bit) may not.
#[test]
fn an_x_loop_condition_merges_the_paths() {
    let m = ok("loop_rt_x");
    let at = |en: &str, b: &str| {
        let r = run(&m, &[("en", en), ("b", b)]);
        [r["y"].clone(), r["z"].clone(), r["k"].clone()]
    };
    assert_eq!(at("1", "0"), ["0001", "1111", "01"]);
    assert_eq!(at("1", "1"), ["0011", "1111", "10"]);
    assert_eq!(at("0", "0"), ["00xx", "1111", "xx"]);
}

#[test]
fn a_condition_without_a_visible_bound_is_eqv0127() {
    let d = err("loop_rt_wide");
    assert_eq!(d[0].code(), EQV0127, "{d:?}");
    assert!(
        d[0].message.contains("cap of 4096 iterations")
            && d[0].message.contains("no bound shows")
            && d[0].message.ends_with("at loop_rt_wide.sv:5:5"),
        "{}",
        d[0].message
    );
}

#[test]
fn a_bound_that_is_a_named_value_of_an_enum_is_a_constant() {
    let m = ok("loop_enum_bound");
    // No iteration is under a guard.
    use sc_equiv_model::ir::Op;
    assert!(!top(&m).nodes.iter().any(|n| matches!(n.op, Op::Mux { .. })));
    for a in 0..16u32 {
        assert_eq!(out(&m, &[("a", &bin(a, 4))], "y"), bin(a & 0b1100, 4));
    }
}

#[test]
fn break_under_a_signal_ends_the_later_iterations() {
    let m = ok("loop_dyn_break");
    for a in 0u32..16 {
        // y[i] = 1 below the lowest set bit of a.
        let low = (0..4).find(|i| a >> i & 1 == 1).unwrap_or(4);
        let want = (1u32 << low) - 1;
        assert_eq!(
            out(&m, &[("a", &bin(a, 4))], "y"),
            bin(want, 4),
            "a {a:04b}"
        );
    }
}

#[test]
fn continue_under_a_signal_runs_the_step_and_the_later_iterations() {
    let m = ok("loop_dyn_continue");
    for a in 0u32..16 {
        let ins = [("a", bin(a, 4))];
        let ins: Vec<(&str, &str)> = ins.iter().map(|(n, v)| (*n, v.as_str())).collect();
        assert_eq!(out(&m, &ins, "y"), bin(!a & 0xf, 4), "y {a:04b}");
        assert_eq!(
            out(&m, &ins, "n"),
            bin((!a & 0xf).count_ones(), 3),
            "n {a:04b}"
        );
    }
}

#[test]
fn break_in_a_nested_arm_and_the_loop_variable_after_the_loop() {
    let m = ok("loop_dyn_nested");
    for v in 0u32..4096 {
        let (p, mm, d) = (v & 0xf, v >> 4 & 0xf, v >> 8 & 0xf);
        let ins = [("p", bin(p, 4)), ("m", bin(mm, 4)), ("d", bin(d, 4))];
        let ins: Vec<(&str, &str)> = ins.iter().map(|(n, v)| (*n, v.as_str())).collect();
        let first = (0..4).find(|i| (p & mm) >> i & 1 == 1);
        let (y, idx, hit) = match first {
            Some(k) => (u32::from(d >> k & 1 == 0), k, 1),
            None => (0, 4, 0),
        };
        let got = run(&m, &ins);
        assert_eq!(got["y"], bin(y, 1), "y {v:012b}");
        assert_eq!(got["idx"], bin(idx, 3), "idx {v:012b}");
        assert_eq!(got["hit"], bin(hit, 1), "hit {v:012b}");
    }
}

#[test]
fn a_known_variable_written_after_a_break_keeps_the_bound() {
    let m = ok("loop_dyn_while");
    for a in 0u32..16 {
        let k = (0..4).find(|i| a >> i & 1 == 1).unwrap_or(4);
        assert_eq!(out(&m, &[("a", &bin(a, 4))], "k"), bin(k, 3), "a {a:04b}");
    }
}

#[test]
fn break_and_continue_in_the_arms_of_a_case() {
    let m = ok("loop_dyn_case");
    for s in 0u32..256 {
        let mut y = 0u32;
        for i in 0..4 {
            match s >> (2 * i) & 3 {
                0 => continue,
                1 => break,
                _ => y |= 1 << i,
            }
        }
        assert_eq!(out(&m, &[("s", &bin(s, 8))], "y"), bin(y, 4), "s {s:08b}");
    }
}

/// The values of `loop_dyn_x` under `rules`, for `en` and `a`.
fn dyn_x(rules: &Rules, en: &str, a: &str) -> BTreeMap<String, String> {
    let m = map_with("loop_dyn_x", rules).unwrap_or_else(|d| panic!("{d:?}"));
    run(&m, &[("en", en), ("a", a)])
}

#[test]
fn jumps_under_defined_conditions_in_the_x_fixture() {
    for a in 0u32..4 {
        let got = dyn_x(&Rules::exact(), "1", &bin(a, 2));
        let first = (0..2).find(|i| a >> i & 1 == 1);
        let y = match first {
            Some(0) => 0b01,
            Some(_) => 0b11,
            None => 0,
        };
        assert_eq!(got["y"], bin(y, 2), "y {a:02b}");
        assert_eq!(got["k4"], bin(first.unwrap_or(2), 2), "k4 {a:02b}");
        assert_eq!(got["k2"], bin(first.unwrap_or(2), 2), "k2 {a:02b}");
        assert_eq!(got["c"], bin(!a & 3, 2), "c {a:02b}");
    }
}

#[test]
fn a_break_under_an_x_condition_makes_the_guard_x_and_merges() {
    // en = 0: v[0] is x. The break at i = 0 may run: `stop` is x and every later statement
    // runs under `if (!stop)`, which merges like an `if` on x. `y` holds 01 on the path that
    // broke and the old value elsewhere: after i = 0 it is 0x; at i = 1 with v[1] = 1 the
    // guarded write of 11 merges with 0x into xx, with v[1] = 0 nothing is written.
    let got = dyn_x(&Rules::exact(), "0", "00");
    assert_eq!(got["y"], "0x");
    let got1 = dyn_x(&Rules::exact(), "0", "10");
    assert_eq!(got1["y"], "xx");
    // A four-state loop variable read after the loop: j is 0 or 1 after the step of i = 0
    // (0x). With v[1] = 1 every path has stopped (x | 1 = 1), so the last step does not run;
    // with v[1] = 0 the step to 2 merges with 0x.
    assert_eq!(got1["k4"], "0x");
    assert_eq!(got["k4"], "xx");
    // A two-state loop variable keeps the x of each merge, as the four-state one does (rule
    // "two-state merge").
    assert_eq!(got["k2"], "xx");
    assert_eq!(got1["k2"], "0x");
    // A continue under x: the guarded write of c[0] merges with 0; the continue path goes on
    // at the step, so i = 1 runs with a defined guard.
    assert_eq!(got["c"], "1x");
    assert_eq!(got1["c"], "0x");
}

#[test]
fn mutation_jump_on_x_not_taken_is_caught() {
    use sc_equiv_model::rules::Mutation;
    let rules = Rules::mutated(Mutation::JumpOnXNotTaken);
    // The guarded statements run as if no jump ran: the write of 11 at i = 1 and of c[0]
    // are kept instead of merged.
    let got = dyn_x(&rules, "0", "10");
    assert_eq!(got["y"], "11", "{got:?}");
    let got = dyn_x(&rules, "0", "00");
    assert_eq!(got["c"], "11", "{got:?}");
}

#[test]
fn jumps_in_the_other_loop_forms() {
    let m = ok("loop_dyn_forms");
    let low = |v: u32, w: u32| (0..w).find(|i| v >> i & 1 == 1).unwrap_or(w);
    for a in 0u32..256 {
        let ins = [
            ("en", "1".to_owned()),
            ("a", bin(a, 8)),
            ("s", "01".to_owned()),
        ];
        let ins: Vec<(&str, &str)> = ins.iter().map(|(n, v)| (*n, v.as_str())).collect();
        let got = run(&m, &ins);
        // A break of every path at i = 2.
        assert_eq!(got["y"], bin((1 << low(a, 8).min(2)) - 1, 8), "y {a:08b}");
        assert_eq!(got["w"], bin(low(a, 5).min(4), 3), "w {a:08b}");
        // foreach m[k, l] runs bits 3, 2, 1, 0 and leaves at the first set bit.
        let mut f = 0;
        for b in (0..4).rev() {
            if a >> b & 1 == 1 {
                break;
            }
            f |= 1 << b;
        }
        assert_eq!(got["f"], bin(f, 4), "f {a:08b}");
        assert_eq!(got["d"], bin((1 << low(a & 0xf, 4)) - 1, 4), "d {a:08b}");
        assert_eq!(got["r"], bin((1 << low(a >> 4, 4)) - 1, 4), "r {a:08b}");
        let pair = |p: u32| (1u32 << low(p, 2)) - 1;
        assert_eq!(
            got["n"],
            bin(pair(a & 3) | pair(a >> 2 & 3) << 2, 4),
            "n {a:08b}"
        );
        // The inner loop runs twice and adds the count below the lowest set bit of a[1:0].
        assert_eq!(got["t2"], bin(2 * low(a & 3, 2), 3), "t2 {a:08b}");
        assert_eq!(
            got["q"],
            bin(pair(a & 3) | pair(a >> 2 & 3) << 2, 4),
            "q {a:08b}"
        );
        assert_eq!(got["u"], bin((1 << low(a & 0xf, 4)) - 1, 4), "u {a:08b}");
    }
    // s = 0: the first iteration breaks.
    let got = run(&m, &[("en", "1"), ("a", "00000000"), ("s", "00")]);
    assert_eq!(got["u"], "0000");
    // No item matches a unique case without default: the flags it writes are x, so every
    // later write merges.
    let got = run(&m, &[("en", "1"), ("a", "00000000"), ("s", "10")]);
    assert_eq!(got["u"], "xxxx");
    // en = 0: c is x. Every path has left the loop at i = 2, so the bits above stay 0.
    let got = run(&m, &[("en", "0"), ("a", "00000000"), ("s", "01")]);
    assert_eq!(&got["y"][..5], "00000", "{got:?}");
}

#[test]
fn a_unique_case_without_a_match_may_stop_a_path_without_a_break() {
    let m = ok("loop_dyn_viol");
    // s = 0: the case breaks at i = 0.
    assert_eq!(out(&m, &[("s", "00")], "y"), "0");
    // No match: the flags are x, each on its own, so a path may have stopped without a break
    // and go on at i = 1, where y = 1 merges with 0. The break at i == 0 does not end the loop.
    for s in ["01", "10", "11"] {
        assert_eq!(out(&m, &[("s", s)], "y"), "x", "s {s}");
    }
}

#[test]
fn a_case_whose_every_arm_breaks_ends_a_loop_without_a_bound() {
    let m = ok("loop_dyn_allbreak");
    assert_eq!(out(&m, &[("s", "00")], "y"), "01");
    for s in ["01", "10", "11"] {
        assert_eq!(out(&m, &[("s", s)], "y"), "10", "s {s}");
    }
}

#[test]
fn a_break_under_a_signal_in_a_clocked_block() {
    let m = ok("loop_dyn_ff");
    for a in 0u32..16 {
        let ain = bin(a, 4);
        let got = crate::map_subprog::run_clk(&m, "clk", &[&[("a", &ain)], &[("a", "0000")]]);
        // The register starts at 0 in this trace; the loop toggles the bits below the lowest
        // set bit of a and the register holds the others.
        let low = (0..4).find(|i| a >> i & 1 == 1).unwrap_or(4);
        assert_eq!(got[1]["q"], bin((1 << low) - 1, 4), "a {a:04b}");
    }
}

#[test]
fn a_loop_variable_written_after_a_continue_is_not_a_constant() {
    // The path of the continue reaches the step with the old value of `i`.
    let d = err("loop_dyn_cont_write");
    assert_eq!(*d[0].code(), EQV0123, "{d:?}");
    assert!(d[0].message.contains("condition of the loop"), "{d:?}");
}

#[test]
fn unroll_cap_is_eqv0127() {
    let d = err_with("loop_cap", 5);
    assert_eq!(d[0].code(), EQV0127, "{d:?}");
    assert!(d[0].message.contains("cap of 5"), "{d:?}");
    // The message names the file of the loop.
    assert!(d[0].message.contains("loop_cap.sv:"), "{d:?}");
    // At the cap exactly the loop is mapped.
    let (ast, _) = read(&bytes("loop_cap")).unwrap();
    map_opts(
        &ast,
        "loop_cap",
        None,
        &Rules::exact(),
        &MapOptions {
            unroll_cap: 10,
            ..MapOptions::default()
        },
    )
    .unwrap();
}

#[test]
fn endless_loop_hits_the_default_cap() {
    let d = err("loop_endless");
    assert_eq!(d[0].code(), EQV0127, "{d:?}");
    assert!(d[0].message.contains("65536"), "{d:?}");
}

#[test]
fn increment_is_assignment() {
    let m = ok("loop_incr");
    assert_eq!(out(&m, &[("a", "0011")], "p"), "0101");
    assert_eq!(out(&m, &[("a", "1111")], "p"), "0001");
    assert_eq!(out(&m, &[("a", "0000")], "q"), "1111");
    assert_eq!(out(&m, &[("a", "0100")], "q"), "0011");
}

#[test]
fn off_by_one_bound_differs() {
    let m = ok("loop_off_by_one");
    let ins = [("a", "00001111")];
    assert_eq!(out(&m, &ins, "full"), "00001111");
    assert_eq!(out(&m, &ins, "less"), "00000111");
}

#[test]
fn supported_rows_are_listed_once() {
    let names: Vec<_> = sc_equiv_rtl::map::proc_loop::SUPPORTED
        .iter()
        .map(|c| c.name)
        .collect();
    for k in [
        "ForLoop",
        "WhileLoop",
        "DoWhileLoop",
        "RepeatLoop",
        "ForeachLoop",
        "Break",
        "Continue",
        "Postincrement",
    ] {
        assert!(names.contains(&k), "{k}");
    }
}

#[test]
fn write_under_dynamic_condition_makes_the_loop_variable_unknown() {
    let d = err("loop_dyn_write");
    assert_eq!(d[0].code(), EQV0123, "{d:?}");
}

#[test]
fn branch_write_does_not_leak_a_stale_value_into_the_other_branch() {
    let m = ok("loop_branch");
    assert_eq!(out(&m, &[("c", "0"), ("a", "0001")], "y"), "0011");
    // c = 1: j becomes 3 in the first iteration and the else arm never runs.
    assert_eq!(out(&m, &[("c", "1"), ("a", "0001")], "y"), "0000");
}

#[test]
fn automatic_variable_starts_fresh_in_each_iteration() {
    // t is read in iteration 1 before that iteration writes it: a[0] would be the value of
    // iteration 0 if it were kept, and an `int` starts at 0 (Table 6-7).
    let m = ok("loop_auto");
    assert_eq!(out(&m, &[("a", "1111")], "y"), "0000");
}

#[test]
fn nonblocking_writes_are_not_known_values() {
    use sc_equiv_model::ir::Module;
    use sc_equiv_rtl::ast::NodeId;
    use sc_equiv_rtl::map::expr::ExprCtx;
    use sc_equiv_rtl::map::proc_comb::{Assign, lower_stmts};
    let (ast, _) = read(&bytes("loop_nb")).unwrap();
    let mut ctx = ExprCtx::new(
        &ast,
        Module {
            name: "m".into(),
            ports: vec![],
            sigs: vec![],
            nodes: vec![],
            regs: vec![],
            latches: vec![],
            clock_gates: vec![],
            insts: vec![],
        },
    );
    let mut y_id = None;
    let mut body = None;
    for (i, n) in ast.nodes().iter().enumerate() {
        let id = NodeId(u32::try_from(i).unwrap());
        if n.kind == "Variable" {
            let w = ctx.type_of(n).unwrap().width;
            let s = ctx.new_sig(w).unwrap();
            ctx.symbols.insert(id, s);
            if n.name == "y" {
                y_id = Some(id);
            }
        }
        if n.kind == "ProceduralBlock" {
            body = ast.child(n, "body").unwrap();
        }
    }
    let l = lower_stmts(&mut ctx, &[body.unwrap()], Assign::NonBlocking).unwrap();
    let y = &l.syms[&y_id.unwrap()];
    // `n == 2` reads the old n, not the 2 that the block assigns, so the writes of y[m] stay
    // under a mux; a folded condition would write the bits unconditionally.
    let has_mux = ctx
        .module
        .nodes
        .iter()
        .any(|n| matches!(n.op, sc_equiv_model::ir::Op::Mux { .. }));
    assert!(has_mux, "the condition on n was folded as a known constant");
    assert!(y.written.iter().all(|w| *w));
}

/// The pseudo-LRU update of a 4 entry TLB, as the SV of `loop_in_branch` writes it.
fn plru(hit: u32, acc: bool, q: u32) -> u32 {
    let mut t = q;
    for i in 0..4u32 {
        if (hit >> i) & 1 == 1 && acc {
            for lvl in 0..2u32 {
                let base = (1u32 << lvl) - 1;
                let sh = 2 - lvl;
                let ni = !((i >> (sh - 1)) & 1) & 1;
                let at = base + (i >> sh);
                t = (t & !(1 << at)) | (ni << at);
            }
        }
    }
    t
}

#[test]
fn a_for_header_variable_under_a_branch_is_known_by_its_own_init_condition_and_step() {
    let m = ok("loop_in_branch");
    for hit in 0..16u32 {
        for acc in [false, true] {
            for q in [0u32, 5, 7] {
                let (ht, qt) = (bin(hit, 4), bin(q, 3));
                let ins = [
                    ("hit", ht.as_str()),
                    ("acc", if acc { "1" } else { "0" }),
                    ("q", qt.as_str()),
                ];
                assert_eq!(
                    out(&m, &ins, "t"),
                    bin(plru(hit, acc, q), 3),
                    "hit {hit} acc {acc} q {q}"
                );
            }
        }
    }
}

#[test]
fn a_loop_bound_with_a_system_call_on_a_parameter_is_a_constant() {
    let m = ok("loop_clog2_bound");
    for a in 0..16u32 {
        let at = bin(a, 4);
        // $clog2(4) is 2: the loop copies bits 0 and 1.
        assert_eq!(
            out(&m, &[("a", at.as_str())], "y"),
            bin(a & 3, 4),
            "a = {a}"
        );
    }
}

#[test]
fn a_body_that_writes_the_control_variable_under_a_condition_is_still_refused() {
    let d = err("loop_ctl_written");
    assert_eq!(d[0].code(), EQV0123, "{d:?}");
    // The message names the loop condition by file, line and column.
    assert!(
        d[0].message.ends_with("at loop_ctl_written.sv:14:34"),
        "{}",
        d[0].message
    );
}

#[test]
fn a_constant_that_decides_a_logical_operator_closes_no_loop() {
    // IEEE 1800-2023 11.4.7: `0 && x` is 0 and `1 || x` is 1, x operand included.
    let m = ok("loop_gate_param");
    for a in ["0", "1", "x"] {
        for b in ["0", "1", "x"] {
            let o = run(&m, &[("a", a), ("b", b)]);
            assert_eq!(o["p"], "0", "a = {a}");
            assert_eq!(o["q"], a, "a = {a}");
            assert_eq!(o["r"], "1", "b = {b}");
            assert_eq!(o["s"], "1", "b = {b}");
        }
    }
}

#[test]
fn vector_and_right_hand_constants_decide_a_logical_operator() {
    let m = ok("loop_gate_vec");
    for v in ["0", "1", "x"] {
        let o = run(&m, &[("a", v), ("b", v), ("c", v)]);
        assert_eq!(o["pa"], "0", "{v}");
        assert_eq!(o["pb"], "0", "{v}");
        assert_eq!(o["pc"], "1", "{v}");
    }
}

#[test]
fn constants_that_do_not_decide_are_still_loops() {
    // `s || 2'b00` is `s`, and `2'b0x && q` is x or 0 by `q`: neither is decided.
    let m = map_with("loop_gate_vec_real", &Rules::exact()).unwrap();
    let d = verify(&m).expect_err("two loops");
    assert_eq!(d.len(), 2, "{d:#?}");
    assert!(d.iter().all(|x| x.code().as_str() == "EQV0303"), "{d:#?}");
    let text: Vec<&str> = d.iter().map(|x| x.message.as_str()).collect();
    assert!(
        text.iter().any(|t| t.contains("pd") && t.contains("sd"))
            && text.iter().any(|t| t.contains("pe") && t.contains("qe")),
        "{text:?}"
    );
}

#[test]
fn a_constant_that_does_not_decide_a_logical_operator_is_still_a_loop() {
    let m = map_with("loop_gate_real", &Rules::exact()).unwrap();
    let d = verify(&m).expect_err("q reads itself through p");
    assert_eq!(d.len(), 1, "{d:#?}");
    assert_eq!(d[0].code().as_str(), "EQV0303");
    assert_eq!(
        d[0].message,
        "module `loop_gate_real`: combinational loop through bits p, q, sig 3[0], sig 4[0], sig 6[0]"
    );
}
