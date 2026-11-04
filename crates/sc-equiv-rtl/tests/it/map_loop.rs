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
use sc_equiv_rtl::codes::{EQV0123, EQV0127, EQV0147, EQV0153};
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
        &MapOptions { unroll_cap: cap },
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
fn non_constant_bound_is_eqv0123() {
    let d = err("loop_nonconst");
    assert_eq!(d[0].code(), EQV0123, "{d:?}");
    assert!(d[0].message.contains("condition of the loop"), "{d:?}");
}

#[test]
fn break_under_non_constant_condition_is_eqv0153() {
    let d = err("loop_dyn_break");
    assert_eq!(*d[0].code(), EQV0153, "{d:?}");
    assert!(d[0].message.contains("break"), "{d:?}");
}

#[test]
fn unroll_cap_is_eqv0127() {
    let d = err_with("loop_cap", 5);
    assert_eq!(d[0].code(), EQV0127, "{d:?}");
    assert!(d[0].message.contains("cap of 5"), "{d:?}");
    // At the cap exactly the loop is mapped.
    let (ast, _) = read(&bytes("loop_cap")).unwrap();
    map_opts(
        &ast,
        "loop_cap",
        None,
        &Rules::exact(),
        &MapOptions { unroll_cap: 10 },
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
    // t is read in iteration 1 before that iteration writes it: its value would be the one
    // of iteration 0 if it were kept.
    let d = err("loop_auto");
    assert_eq!(*d[0].code(), EQV0147, "{d:?}");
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
