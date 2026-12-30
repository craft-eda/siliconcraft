#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::pedantic,
    reason = "tests"
)]

//! The mapping of unpacked arrays and instance arrays on the recorded worker output
//! (`tests/ast/array_*.json`, written by `cargo xtask equiv record` from `tests/rtl/array_*.sv`).
//! Combinational cases are blasted with the four-state rules and evaluated on inputs given as
//! strings of `0`, `1` and `x` (most significant bit first); registers are evaluated step by step
//! with the one-clock encoding. A port is named by its key: `y` for a vector, `y[2]` for the
//! element 2 of an array port.

use std::collections::BTreeMap;
use std::path::PathBuf;

use sc_api::diag::Diagnostic;
use sc_equiv_model::aig::{AigBuilder, Init, Trace, eval};
use sc_equiv_model::blast::{self, Encoding, XLit};
use sc_equiv_model::ir::{
    Bit4, Bits4, Dir, Edge, Level, Model, Module, Node, Op, SelectForm, Sig, SigId,
};
use sc_equiv_model::rules::Rules;
use sc_equiv_model::seq::{ClockSpec, clock_nets_with, one_clock};
use sc_equiv_model::verify::verify;
use sc_equiv_rtl::codes::{EQV0133, EQV0159, EQV0197};
use sc_equiv_rtl::json::read;

fn bytes(name: &str) -> Vec<u8> {
    let p = PathBuf::from(crate::manifest_dir())
        .join("tests/ast")
        .join(format!("{name}.json"));
    std::fs::read(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display()))
}

fn map_name(name: &str) -> Result<Model, Vec<Diagnostic>> {
    let (ast, _) = read(&bytes(name)).unwrap();
    sc_equiv_rtl::map::map(&ast, name, None, &Rules::exact())
}

fn ok(name: &str) -> Model {
    let m = map_name(name).unwrap_or_else(|d| panic!("{name}: {d:?}"));
    verify(&m).unwrap_or_else(|d| panic!("{name}: {d:?}"));
    m
}

fn err(name: &str) -> Vec<Diagnostic> {
    map_name(name).expect_err(name)
}

fn top(m: &Model) -> &Module {
    &m.modules[m.top.index()]
}

/// The constant that an `Op::Const` node of `m` drives the signal `s` with: `Reg::async_rst`
/// holds its value as a signal.
fn const_of(m: &Module, s: SigId) -> Bits4 {
    m.nodes
        .iter()
        .find(|n| n.out == s)
        .and_then(|n| match &n.op {
            Op::Const(b) => Some(b.clone()),
            _ => None,
        })
        .unwrap_or_else(|| panic!("sig {s:?} is not driven by a constant"))
}

fn bin(v: u32, w: usize) -> String {
    (0..w)
        .rev()
        .map(|b| if v >> b & 1 == 1 { '1' } else { '0' })
        .collect()
}

fn text(bits: &[XLit], e: &sc_equiv_model::aig::Evaluation, step: usize) -> String {
    bits.iter()
        .rev()
        .map(|l| {
            if e.value(step, l.x) {
                'x'
            } else if e.value(step, l.v) {
                '1'
            } else {
                '0'
            }
        })
        .collect()
}

/// Evaluates every output port of the top module on the inputs (a missing input is all 0).
fn run(m: &Model, ins: &[(&str, &str)]) -> BTreeMap<String, String> {
    run_with(m, ins, &Rules::exact())
}

/// As [`run`], with the given rules.
fn run_with(m: &Model, ins: &[(&str, &str)], rules: &Rules) -> BTreeMap<String, String> {
    let module = top(m);
    let mut aig = AigBuilder::new();
    let mut inputs = BTreeMap::new();
    let mut values: Vec<bool> = Vec::new();
    for p in module.ports.iter().filter(|p| p.dir == Dir::In) {
        let name = p.name.key();
        let width = module.sigs[p.sig.index()].width as usize;
        let given = ins
            .iter()
            .find(|(n, _)| *n == name)
            .map_or("0".repeat(width), |(_, t)| (*t).to_owned());
        let chars: Vec<char> = given.chars().rev().collect();
        assert_eq!(chars.len(), width, "{name}");
        let mut xl = Vec::new();
        for (i, c) in chars.iter().enumerate() {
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
        .map(|p| (p.name.key(), b.sigs[&p.sig].clone()))
        .collect();
    let g = aig.finish().unwrap();
    let trace = Trace {
        init: vec![],
        steps: vec![values],
    };
    let e = eval(&g, &trace);
    outs.into_iter()
        .map(|(n, bits)| (n, text(&bits, &e, 0)))
        .collect()
}

fn out(m: &Model, ins: &[(&str, &str)], name: &str) -> String {
    run(m, ins)
        .remove(name)
        .unwrap_or_else(|| panic!("no output {name}"))
}

/// Runs the model for the steps given as `(input, value)` lists (a missing input is all 0) and
/// returns the outputs of each step (values before the edge of the step).
fn run_seq(m: &Model, clock: &str, steps: &[&[(&str, &str)]]) -> Vec<BTreeMap<String, String>> {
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
        .map(|p| (p.name.key(), p.sig))
        .collect();
    let aig = b.finish().unwrap();
    let ins: Vec<_> = module
        .ports
        .iter()
        .filter(|p| p.dir == Dir::In && p.name.key() != clock)
        .collect();
    let values: Vec<Vec<bool>> = steps
        .iter()
        .map(|st| {
            let mut v = Vec::new();
            for p in &ins {
                let name = p.name.key();
                let w = module.sigs[p.sig.index()].width as usize;
                let given = st
                    .iter()
                    .find(|(n, _)| *n == name)
                    .map_or("0".repeat(w), |(_, t)| (*t).to_owned());
                assert_eq!(given.len(), w, "{name}");
                v.extend(given.chars().rev().map(|c| c == '1'));
            }
            v
        })
        .collect();
    // A free latch (the free start of a register without a reset) starts at 1 in this trace, so
    // a bit that shows its start is told apart from a bit the design sets to 0.
    let init: Vec<bool> = aig
        .latches()
        .iter()
        .map(|l| !matches!(l.init, Init::Zero))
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
                .map(|(n, s)| (n.clone(), text(&blasted.sigs[s], &ev, t)))
                .collect()
        })
        .collect()
}

fn col(got: &[BTreeMap<String, String>], out: &str) -> Vec<String> {
    got.iter().map(|s| s[out].clone()).collect()
}

fn reg_names(m: &Model) -> Vec<String> {
    let mut v: Vec<String> = top(m).regs.iter().map(|r| r.name.to_string()).collect();
    v.sort();
    v
}

fn producer(m: &Module, s: SigId) -> &sc_equiv_model::ir::Node {
    m.nodes
        .iter()
        .find(|n| n.out == s)
        .unwrap_or_else(|| panic!("no node makes sig {}", s.index()))
}

// ---- names ----

#[test]
fn element_names_by_declared_index() {
    let m = ok("array_names");
    // A descending range names the elements 2, 1, 0; the two-dimensional array has a descending
    // and an ascending range. Only the written elements are registers.
    assert_eq!(
        reg_names(&m),
        [
            "m[0][0][7:0]",
            "m[1][2][7:0]",
            "mem[0][7:0]",
            "mem[1][7:0]",
            "mem[2][7:0]"
        ]
    );
    // The elements hold the values the declared indices name: a three-stage shift.
    let got = run_seq(
        &m,
        "clk",
        &[
            &[("d", "01011010")],
            &[("d", "00000000")],
            &[("d", "00000000")],
            &[("d", "00000000")],
        ],
    );
    let x = "11111111";
    let a = "01011010";
    assert_eq!(col(&got, "q"), [x, x, x, a]);
    assert_eq!(col(&got, "r"), [x, x, a, "00000000"]);
}

/// A process that writes a part of an element holds a register of its own, which has the name of
/// those bits of the element: the halves of `mem[k]`, and the bits of a two-dimensional array.
#[test]
fn a_register_of_part_of_an_element_is_named_by_its_bits() {
    let m = ok("array_part_names");
    assert_eq!(
        reg_names(&m),
        [
            "m[1][2][5:3]",
            "mem[0][3:0]",
            "mem[0][7:4]",
            "mem[1][3:0]",
            "mem[1][7:4]"
        ]
    );
    let t = top(&m);
    for r in &t.regs {
        assert_eq!(r.name.width(), Some(u64::from(t.sigs[r.q.index()].width)));
    }
    // The halves are the bits that the names say.
    let got = run_seq(&m, "clk", &[&[("d", "10100011")], &[("d", "00000000")]]);
    assert_eq!(col(&got, "q")[1], "10100011");
    assert_eq!(array_bit_of(&m, "mem[0][3:0]"), 8);
    assert_eq!(array_bit_of(&m, "mem[0][7:4]"), 12);
    assert_eq!(array_bit_of(&m, "mem[1][7:4]"), 4);
}

/// The lowest bit that the register `name` holds in the signal of its array: the register output
/// is one argument of the concatenation that joins the array, and the bits after it are below.
fn array_bit_of(m: &Model, name: &str) -> u32 {
    let t = top(m);
    let r = t
        .regs
        .iter()
        .find(|r| r.name.to_string() == name)
        .unwrap_or_else(|| panic!("no register {name}"));
    let join = t
        .nodes
        .iter()
        .find(|n| n.op == Op::Concat && n.args.contains(&r.q))
        .unwrap_or_else(|| panic!("{name} joins no array"));
    let at = join.args.iter().position(|a| *a == r.q).unwrap();
    join.args[at + 1..]
        .iter()
        .map(|a| t.sigs[a.index()].width)
        .sum()
}

#[test]
fn named_register_holds_the_bits_of_its_element() {
    let m = ok("array_names");
    // The first declared element holds the most significant bits. mem[2:0]: element 2 is the
    // top; m[1:0][0:2]: the six elements run m[1][0], m[1][1], m[1][2], m[0][0], m[0][1], m[0][2]
    // from the top, so m[1][2] is the third and m[0][0] the fourth.
    assert_eq!(array_bit_of(&m, "mem[2][7:0]"), 16);
    assert_eq!(array_bit_of(&m, "mem[1][7:0]"), 8);
    assert_eq!(array_bit_of(&m, "mem[0][7:0]"), 0);
    assert_eq!(array_bit_of(&m, "m[1][2][7:0]"), 24);
    assert_eq!(array_bit_of(&m, "m[0][0][7:0]"), 16);
}

// ---- reads ----

fn rd(i: &str) -> Vec<(&str, &str)> {
    vec![
        ("i", i),
        ("a", "00010001"),
        ("b", "00100010"),
        ("c", "00110011"),
    ]
}

#[test]
fn constant_index_read() {
    let m = ok("array_read");
    assert_eq!(out(&m, &rd("00"), "k1"), "00100010");
}

#[test]
fn computed_index_read_merges() {
    let m = ok("array_read");
    // The element the index names, for every index inside the array.
    assert_eq!(out(&m, &rd("00"), "dyn"), "00010001");
    assert_eq!(out(&m, &rd("01"), "dyn"), "00100010");
    assert_eq!(out(&m, &rd("10"), "dyn"), "00110011");
    assert_eq!(out(&m, &rd("01"), "two"), "00100010");
}

#[test]
fn x_index_read_is_x_11_5_1() {
    let m = ok("array_read");
    for i in ["x0", "0x", "xx"] {
        assert_eq!(out(&m, &rd(i), "dyn"), "xxxxxxxx", "{i}");
    }
}

#[test]
fn x_index_reads_x_even_when_all_rows_agree() {
    // Every row of `full` is 0x55 and the index covers rows: a merge would give 0x55, 11.5.1
    // gives x.
    let m = ok("array_read");
    let same = |i| {
        vec![
            ("i", i),
            ("a", "01010101"),
            ("b", "01010101"),
            ("c", "01010101"),
        ]
    };
    assert_eq!(out(&m, &same("10"), "full4"), "01010101");
    for i in ["x0", "0x", "xx"] {
        assert_eq!(out(&m, &same(i), "full4"), "xxxxxxxx", "{i}");
    }
}

#[test]
fn covered_read_equals_the_select_with_the_value_for_no_match() {
    // `full4` has a row for every value of its 2-bit index, so the read ends in the last row
    // and guards the x of the index. Its four-state value must be the one of the select that
    // ends in all x: the row the index names, and x in every bit for an index with an x bit.
    let m = ok("array_read");
    let rows = ["01x10x01", "1x0x0110", "00110011", "xxxx0000", "11111111"];
    for i in ["00", "01", "10", "11", "0x", "x0", "1x", "x1", "xx"] {
        for (k, a) in rows.iter().enumerate() {
            let (b, c) = (rows[(k + 1) % rows.len()], rows[(k + 2) % rows.len()]);
            let want = match i {
                "00" | "11" => (*a).to_owned(),
                "01" => b.to_owned(),
                "10" => c.to_owned(),
                _ => "xxxxxxxx".to_owned(),
            };
            let got = out(&m, &[("i", i), ("a", a), ("b", b), ("c", c)], "full4");
            assert_eq!(got, want, "i {i}, rows {a} {b} {c}");
        }
    }
}

/// A read with a row for every value of the index against a select over `index == k ? row k : ..` that ends
/// in the last row, with the same guard for an x index: every pair of rails of every bit of the index, and
/// 4,096 random values of the rails of the rows. The value rail of an x bit is compared too.
#[test]
fn covered_read_is_the_select_over_the_rows() {
    let m = ok("array_rscale_d8");
    let (mut module, rules) = (top(&m).clone(), Rules::exact());
    let sig = |t: &Module, name: &str| {
        let p = t.ports.iter().find(|p| p.name.key() == name);
        p.unwrap_or_else(|| panic!("no port {name}")).sig
    };
    let (idx, rows) = (sig(&module, "i"), sig(&module, "rows"));
    let read = sig(&module, "p");
    let mut emit = |op: Op, args: Vec<SigId>, width: u32| {
        let out = SigId(module.sigs.len() as u32);
        module.sigs.push(Sig { width, name: None });
        module.nodes.push(Node { op, args, out });
        out
    };
    let row = |k: u32| Op::Slice {
        lo: k * 8,
        width: 8,
    };
    let mut out = emit(row(7), vec![rows], 8);
    for k in (0..7).rev() {
        let row = emit(row(k), vec![rows], 8);
        let key = emit(Op::Const(Bits4::from_u64(3, u64::from(k))), vec![], 3);
        let hit = emit(Op::Eq, vec![idx, key], 1);
        let form = SelectForm::Cond;
        out = emit(Op::Mux { form }, vec![hit, row, out], 8);
    }
    let parity = emit(Op::RedXor, vec![idx], 1);
    let index_x = emit(Op::Xor, vec![parity, parity], 1);
    let mask = emit(Op::Repl(8), vec![index_x], 8);
    let want = emit(Op::Xor, vec![out, mask], 8);

    let mut aig = AigBuilder::new();
    let mut inputs = BTreeMap::new();
    for p in module.ports.iter().filter(|p| p.dir == Dir::In) {
        let bits = (0..module.sigs[p.sig.index()].width).map(|i| XLit {
            v: aig.input(format!("{}.v{i}", p.name.key())),
            x: aig.input(format!("{}.x{i}", p.name.key())),
        });
        inputs.insert(p.sig, bits.collect::<Vec<XLit>>());
    }
    let index: Vec<u32> = inputs[&idx]
        .iter()
        .flat_map(|b| [b.v.var(), b.x.var()])
        .collect();
    let bits = blast::comb(&module, Encoding::Dual, &rules, &mut aig, &inputs, false).unwrap();
    let pairs: Vec<_> = { bits.sigs[&read].iter().zip(&bits.sigs[&want]) }
        .flat_map(|(a, b)| [(a.v, b.v), (a.x, b.x)])
        .collect();
    let aig = aig.finish().unwrap();
    let mut state = 0x9e37_79b9_7f4a_7c15_u64;
    let mut random = || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };
    let mut row = vec![0u64; aig.num_vars() as usize + 1];
    let mut seen = [0u64; 2];
    for rails in 0..64u32 {
        for _ in 0..64 {
            for (_, v) in aig.inputs() {
                let at = index.iter().position(|i| *i == v);
                row[v as usize] = match at {
                    Some(k) if rails >> k & 1 == 1 => u64::MAX,
                    Some(_) => 0,
                    None => random(),
                };
            }
            let of = |row: &[u64], l: sc_equiv_model::aig::Lit| {
                row[l.var() as usize] ^ if l.is_negated() { u64::MAX } else { 0 }
            };
            for (v, a, b) in aig.ands() {
                row[v as usize] = of(&row, a) & of(&row, b);
            }
            for (k, (a, b)) in pairs.iter().enumerate() {
                assert_eq!(of(&row, *a), of(&row, *b), "rails {rails:06b}, literal {k}");
                seen[k % 2] |= of(&row, *a);
            }
        }
    }
    assert_eq!(seen, [u64::MAX; 2]);
}

#[test]
fn covered_read_has_no_x_constant() {
    // The x of a covered read comes from the index alone: no constant with an x bit is in the
    // cone of `full4`, while the read of 3 rows through a 2-bit index (`dyn`) keeps its value
    // for no match.
    let m = ok("array_read");
    let t = top(&m);
    let cone_has_x = |port: &str| {
        let s = t
            .ports
            .iter()
            .find(|p| p.name.key() == port)
            .unwrap_or_else(|| panic!("no port {port}"))
            .sig;
        let mut stack = vec![s];
        let mut seen = std::collections::BTreeSet::new();
        while let Some(s) = stack.pop() {
            if !seen.insert(s) {
                continue;
            }
            let Some(n) = t.nodes.iter().find(|n| n.out == s) else {
                continue;
            };
            if let Op::Const(b) = &n.op
                && !b.is_two_valued()
            {
                return true;
            }
            stack.extend(n.args.iter().copied());
        }
        false
    };
    assert!(!cone_has_x("full4"));
    assert!(cone_has_x("dyn"));
}

#[test]
fn out_of_range_read_is_x_11_5_1() {
    let m = ok("array_read");
    // Constant index 3 of a 3-element array, and the computed index 3.
    assert_eq!(out(&m, &rd("00"), "oob"), "xxxxxxxx");
    assert_eq!(out(&m, &rd("11"), "dyn"), "xxxxxxxx");
    // A two-state element reads 0.
    assert_eq!(out(&m, &rd("11"), "two"), "00000000");
}

// ---- writes ----

fn wr(i: &str) -> Vec<(&str, &str)> {
    vec![("i", i), ("v", "10101010")]
}

#[test]
fn computed_index_write_changes_one_element() {
    let m = ok("array_write");
    let got = run(&m, &wr("01"));
    assert_eq!(
        (got["o0"].as_str(), got["o1"].as_str(), got["o2"].as_str()),
        ("00010000", "10101010", "00010010")
    );
}

#[test]
fn out_of_range_write_has_no_effect() {
    let m = ok("array_write");
    let got = run(&m, &wr("11"));
    assert_eq!(
        (got["o0"].as_str(), got["o1"].as_str(), got["o2"].as_str()),
        ("00010000", "00010001", "00010010")
    );
}

#[test]
fn x_index_write_merges_the_elements_it_can_name() {
    let m = ok("array_write");
    // The index 1x names 2 or 3: element 2 is merged with the new value, 0 and 1 are kept.
    let got = run(&m, &wr("1x"));
    assert_eq!(
        (got["o0"].as_str(), got["o1"].as_str(), got["o2"].as_str()),
        ("00010000", "00010001", "x0xxx010")
    );
}

fn chain(i: &str, j: &str) -> BTreeMap<String, String> {
    let m = ok("array_write_chain");
    run(&m, &[("i", i), ("j", j), ("v", "1010")])
}

#[test]
fn two_computed_indices_and_a_member_write_one_field() {
    let got = chain("01", "1");
    // d[1][1] takes valid = 1 and target = 1010; the others keep their values.
    assert_eq!(got["o00"], "00001");
    assert_eq!(got["o01"], "00010");
    assert_eq!(got["o10"], "00100");
    assert_eq!(got["o11"], "11010");
    let got = chain("00", "0");
    assert_eq!(got["o00"], "11010");
    assert_eq!(got["o11"], "01000");
}

#[test]
fn a_chain_write_outside_its_array_has_no_effect() {
    let got = chain("10", "1");
    assert_eq!(
        (
            got["o00"].as_str(),
            got["o01"].as_str(),
            got["o10"].as_str(),
            got["o11"].as_str()
        ),
        ("00001", "00010", "00100", "01000")
    );
}

#[test]
fn an_x_index_in_a_chain_write_merges_the_elements_it_can_name() {
    let got = chain("0x", "0");
    // Index 0x names d[0][0] or d[1][0]: both merge with the new value, the others stay.
    assert_eq!(got["o01"], "00010");
    assert_eq!(got["o11"], "01000");
    assert_eq!(got["o00"], "xx0xx");
    assert_eq!(got["o10"], "xxxx0");
}

#[test]
fn a_part_of_an_element_at_a_computed_index_is_a_masked_write_7_4_5() {
    // A free start is 1 in the trace, so the bits a write leaves keep showing 1.
    let m = ok("array_write_elem_part");
    let got = run_seq(
        &m,
        "clk",
        &[
            &[("addr", "000"), ("be", "01"), ("wd", "10100101")],
            &[("addr", "100"), ("be", "10"), ("wd", "00111100")],
            // An index outside the array writes nothing.
            &[("addr", "110"), ("be", "11"), ("wd", "00000000")],
            &[("addr", "111"), ("be", "11"), ("wd", "00000000")],
            &[("addr", "000"), ("be", "11"), ("wd", "00000000")],
            &[],
        ],
    );
    assert_eq!(
        col(&got, "m0"),
        [
            "11111111", "11110101", "11110101", "11110101", "11110101", "00000000"
        ]
    );
    assert_eq!(
        col(&got, "m4"),
        [
            "11111111", "11111111", "00111111", "00111111", "00111111", "00111111"
        ]
    );
}

#[test]
fn range_selects_of_an_element_at_a_computed_index() {
    let m = ok("array_write_elem_range");
    // `[0:7]` prints index 0 first: `d[i][0:3]` is v[7:4], `d[i][6-:2]` is indices 5 and 6.
    let v = "10110110";
    let want = "10110100";
    for i in 0..4u32 {
        let got = run(&m, &[("i", &bin(i, 2)), ("v", v)]);
        let zero = "00000000";
        assert_eq!(got["o0"], if i == 0 { want } else { zero }, "i = {i}");
        assert_eq!(got["o3"], if i == 3 { want } else { zero }, "i = {i}");
    }
    // An index that may be 2 or 3 merges element 3 with its old value.
    let got = run(&m, &[("i", "1x"), ("v", v)]);
    assert_eq!(got["o0"], "00000000");
    assert_eq!(got["o3"], "x0xx0x00");
}

#[test]
fn a_part_with_a_computed_base_of_a_computed_element_writes_its_bits() {
    let m = ok("array_write_chain_range");
    for (i, j, want) in [
        ("00", "0", "00000011"),
        ("00", "1", "00000110"),
        ("01", "0", "00000000"),
    ] {
        assert_eq!(out(&m, &[("i", i), ("j", j)], "o"), want, "{i} {j}");
    }
}

#[test]
fn x_index_into_a_two_state_array_merges_the_elements_it_can_name() {
    // `mem[x0] = 9`: the index names element 0 or 2; element 0 merges 1 and 9 (bit 3 differs).
    let m = ok("array_x_index_two");
    assert_eq!(out(&m, &[], "y"), "0000x001");
}

#[test]
fn x_read_of_a_two_state_array_is_x() {
    let m = ok("array_x_read_two");
    for a in ["0", "1", "x"] {
        assert_eq!(out(&m, &[("a", a)], "y"), "xxxxxxxx", "a = {a}");
    }
}

#[test]
fn two_state_bit_and_part_selects_read_x_for_an_x_index_and_0_outside() {
    let m = ok("array_two_state_x");
    let v = 0b1011_0101u32;
    for s in 0..4u32 {
        let (st, vt) = (bin(s, 2), bin(v, 8));
        let ins = [("s", st.as_str()), ("v", vt.as_str())];
        assert_eq!(out(&m, &ins, "b_x"), "x", "s = {s}");
        assert_eq!(out(&m, &ins, "p_x"), "xxxx", "s = {s}");
        // `v[{2'b10, s}]` is bit 8 to 11: outside the 8 bits.
        assert_eq!(out(&m, &ins, "b_oob"), "0", "s = {s}");
        // `v[{s, 1'b1} +: 4]` starts at 1, 3, 5, 7; bits 8 and above read 0.
        let want = (v >> (2 * s + 1)) & 0xf;
        assert_eq!(out(&m, &ins, "p_part"), bin(want, 4), "s = {s}");
        let count = ((v >> (2 * s)) & 0xf).count_ones();
        assert_eq!(out(&m, &ins, "cnt"), bin(count, 4), "s = {s}");
    }
}

#[test]
fn two_state_tables_read_x_for_an_x_index_0_outside_and_the_element_otherwise() {
    let m = ok("array_two_state_x");
    for s in 0..4u32 {
        let s = bin(s, 2);
        // An index with an x bit reads x, also when every row is the same.
        assert_eq!(
            out(&m, &[("s", &s)], "y_x_all_equal"),
            "xxxxxxxx",
            "s = {s}"
        );
        assert_eq!(out(&m, &[("s", &s)], "y_x_short"), "xxxxxxxx", "s = {s}");
        // A defined index reads the element; index 3 is outside SHORT.
        assert_eq!(out(&m, &[("s", &s)], "y_def"), "11111111", "s = {s}");
    }
    for (s, want) in [(0u32, 1u32), (1, 2), (2, 3), (3, 0)] {
        assert_eq!(
            out(&m, &[("s", &bin(s, 2))], "y_oob"),
            bin(want, 8),
            "s = {s}"
        );
    }
}

#[test]
fn array_slice_assignment() {
    let m = ok("array_slice");
    let ins = [
        ("a0", "00000001"),
        ("a1", "00000010"),
        ("a2", "00000011"),
        ("a3", "00000100"),
    ];
    let got = run(&m, &ins);
    // dst[0:1] = src[2:3] and dst[2:3] = src[0:1].
    assert_eq!(got["w0"], "00000011");
    assert_eq!(got["w1"], "00000100");
    assert_eq!(got["w2"], "00000001");
    assert_eq!(got["w3"], "00000010");
    // cp = src copies element for element.
    assert_eq!(got["c0"], "00000001");
    assert_eq!(got["c3"], "00000100");
    // two = src[1+:2]: its first element is src[1].
    assert_eq!(got["t0"], "00000010");
}

#[test]
fn rom_parameter_table() {
    let m = ok("array_rom");
    assert_eq!(out(&m, &[], "c"), "00110011");
    for (i, v) in [(0, 0x11), (1, 0x22), (2, 0x33), (3, 0x44)] {
        assert_eq!(out(&m, &[("i", &bin(i, 2))], "dyn"), bin(v, 8), "{i}");
    }
    assert_eq!(out(&m, &[], "oob"), "xxxxxxxx");
}

#[test]
fn rom_parameter_shapes() {
    let m = ok("array_rom_shapes");
    // R[3:1] = '{10, 20, 30}: the first value is R[3].
    assert_eq!(out(&m, &[], "a"), "00001010");
    assert_eq!(out(&m, &[], "b"), "00011110");
    // T[2][3] = '{'{1, 2, 3}, '{4, 5, 6}}: T[1][2] is 6.
    assert_eq!(out(&m, &[], "d"), "0110");
    for (i, v) in ["0100", "0101", "0110", "xxxx"].iter().enumerate() {
        assert_eq!(out(&m, &[("i", &bin(i as u32, 2))], "e"), *v, "{i}");
    }
}

// ---- loops, ports, registers ----

#[test]
fn unpacked_foreach_unrolled() {
    let m = ok("array_foreach");
    let ins = [
        ("a", "00000101"),
        ("p[0]", "00000000"),
        ("p[1]", "00000000"),
    ];
    let got = run(&m, &ins);
    // mem[k] = a + k; z = p0 ^ p1 ^ mem[0] ^ ... ^ mem[3] = 5 ^ 6 ^ 7 ^ 8.
    assert_eq!(got["z"], "00001100");
    // g[i][j] = 2 i + j.
    assert_eq!(got["o2"], "0011001000010000");
    let ins = [
        ("a", "00000101"),
        ("p[0]", "00001111"),
        ("p[1]", "00000001"),
    ];
    assert_eq!(out(&m, &ins, "z"), "00000010");
    // No dynamic select: the loop variable is a constant.
    assert!(
        !top(&m)
            .nodes
            .iter()
            .any(|n| matches!(n.op, Op::DynSlice { .. }))
    );
}

#[test]
fn top_unpacked_port_paired_per_element() {
    let m = ok("array_foreach");
    let t = top(&m);
    let names: Vec<(String, Dir, u32)> = t
        .ports
        .iter()
        .map(|p| (p.name.key(), p.dir, t.sigs[p.sig.index()].width))
        .collect();
    let has = |n: &str, d: Dir| {
        names
            .iter()
            .any(|(k, dir, w)| k == n && *dir == d && *w == 8)
    };
    for k in 0..4 {
        assert!(has(&format!("y[{k}]"), Dir::Out), "{names:?}");
    }
    assert!(has("p[0]", Dir::In) && has("p[1]", Dir::In), "{names:?}");
    // The port keeps its declared range for the miter: y[2][7:0].
    assert!(
        t.ports.iter().any(|p| p.name.to_string() == "y[2][7:0]"),
        "{names:?}"
    );
    // The elements are the declared ones in order.
    let got = run(&m, &[("a", "00000101")]);
    for k in 0..4u32 {
        assert_eq!(got[&format!("y[{k}]")], bin(5 + k, 8), "y[{k}]");
    }
}

#[test]
fn register_array_per_element() {
    let m = ok("array_reg");
    let t = top(&m);
    assert_eq!(
        reg_names(&m),
        ["rf[0][7:0]", "rf[1][7:0]", "rf[2][7:0]", "rf[3][7:0]"]
    );
    for r in &t.regs {
        let (_, level, value) = r.async_rst.expect("async reset");
        assert_eq!(level, Level::Low);
        assert_eq!(const_of(t, value), Bits4::repeat(Bit4::Zero, 8));
        assert_eq!(t.sigs[r.q.index()].width, 8);
    }
    let w = |rst: &'static str, we: &'static str, wa: &'static str, ra: &'static str| {
        vec![
            ("rst_n", rst),
            ("we", we),
            ("wa", wa),
            ("ra", ra),
            ("wd", "01011010"),
        ]
    };
    let steps = [
        w("1", "0", "00", "00"),
        w("0", "0", "00", "00"),
        w("1", "1", "10", "10"),
        w("1", "0", "00", "10"),
        w("1", "0", "00", "01"),
        w("1", "0", "00", "11"),
    ];
    let refs: Vec<&[(&str, &str)]> = steps.iter().map(Vec::as_slice).collect();
    let got = run_seq(&m, "clk", &refs);
    let (x, z, a) = ("11111111", "00000000", "01011010");
    assert_eq!(col(&got, "rd"), [x, z, z, a, z, z]);
}

// ---- instance arrays ----

#[test]
fn instance_array_names() {
    let m = ok("array_inst");
    assert_eq!(m.modules.len(), 2);
    let t = top(&m);
    let names: Vec<&str> = t.insts.iter().map(|i| i.name.as_flat()).collect();
    assert_eq!(names, ["u[3]", "u[4]", "u[5]"]);
    // The leaf has one port for each element of its array port.
    let leaf = &m.modules[1];
    let mut lp: Vec<String> = leaf.ports.iter().map(|p| p.name.to_string()).collect();
    lp.sort();
    assert_eq!(lp, ["a[3:0]", "arr[0][3:0]", "arr[1][3:0]", "y[3:0]"]);
    // The highest index is the leftmost instance and takes the most significant bits of the
    // vector (23.3.3.5); every
    // instance gets the array element for element.
    let x = t.ports.iter().find(|p| p.name.key() == "x").unwrap().sig;
    let z0 = t.ports.iter().find(|p| p.name.key() == "z[0]").unwrap().sig;
    let z1 = t.ports.iter().find(|p| p.name.key() == "z[1]").unwrap().sig;
    for (inst, lo) in t.insts.iter().zip([0u32, 4, 8]) {
        let conn = |port: &str| inst.conns.iter().find(|c| c.port == port).unwrap().sig;
        let a = producer(t, conn("a[3:0]"));
        assert_eq!(a.op, Op::Slice { lo, width: 4 }, "{}", inst.name.as_flat());
        assert_eq!(a.args, [x], "{}", inst.name.as_flat());
        for (port, lo) in [("arr[0][3:0]", 4u32), ("arr[1][3:0]", 0)] {
            let el = producer(t, conn(port));
            assert_eq!(
                el.op,
                Op::Slice { lo, width: 4 },
                "{} {port}",
                inst.name.as_flat()
            );
            let whole = producer(t, el.args[0]);
            assert_eq!(whole.op, Op::Concat);
            assert_eq!(whole.args, [z0, z1], "{}", inst.name.as_flat());
        }
    }
}

// ---- unpacked struct ports ----

/// Evaluates a combinational design through its hierarchy (the flattened design of the miter)
/// on two-valued inputs (a missing input is all 0).
pub(crate) fn run_flat(m: &Model, ins: &[(&str, &str)]) -> BTreeMap<String, String> {
    let rules = Rules::exact();
    let nets = clock_nets_with(m, &ClockSpec::None, &rules).unwrap_or_else(|d| panic!("{d:?}"));
    let mut b = AigBuilder::new();
    let blasted = one_clock(m, &nets, Encoding::Dual, &rules, &mut b)
        .unwrap_or_else(|d| panic!("encode: {d:?}"));
    let module = top(m);
    let aig = b.finish().unwrap();
    let mut v = Vec::new();
    for p in module.ports.iter().filter(|p| p.dir == Dir::In) {
        let name = p.name.key();
        let w = module.sigs[p.sig.index()].width as usize;
        let given = ins
            .iter()
            .find(|(n, _)| *n == name)
            .map_or("0".repeat(w), |(_, t)| (*t).to_owned());
        assert_eq!(given.len(), w, "{name}");
        v.extend(given.chars().rev().map(|c| c == '1'));
    }
    let trace = Trace {
        init: vec![false; aig.latches().len()],
        steps: vec![v],
    };
    trace.check_shape(&aig).unwrap();
    let ev = eval(&aig, &trace);
    module
        .ports
        .iter()
        .filter(|p| p.dir == Dir::Out)
        .map(|p| (p.name.key(), text(&blasted.sigs[&p.sig], &ev, 0)))
        .collect()
}

#[test]
fn an_unpacked_struct_port_is_one_port_for_each_leaf() {
    let m = ok("hier_struct_port");
    let leaf = m
        .modules
        .iter()
        .find(|md| md.name == "hier_struct_port_leaf")
        .expect("leaf module");
    let mut names: Vec<String> = leaf.ports.iter().map(|p| p.name.to_string()).collect();
    names.sort();
    assert_eq!(
        names,
        [
            "si.a[1:0]",
            "si.arr[0].c",
            "si.arr[0].d[4:0]",
            "si.arr[1].c",
            "si.arr[1].d[4:0]",
            "si.n.b[3:0]",
            "so.a[1:0]",
            "so.arr[0].c",
            "so.arr[0].d[4:0]",
            "so.arr[1].c",
            "so.arr[1].d[4:0]",
            "so.n.b[3:0]",
            "y[3:0]",
        ]
    );
    for (a, b, c, d0, d1) in [
        (0b01u32, 0b0011u32, 0b01u32, 0b10110u32, 0b01001u32),
        (0b10, 0b1111, 0b10, 0b00001, 0b11100),
        (0b11, 0b0110, 0b11, 0b11111, 0b00000),
    ] {
        let got = run_flat(
            &m,
            &[
                ("a", &bin(a, 2)),
                ("b", &bin(b, 4)),
                ("c", &bin(c, 2)),
                ("d0", &bin(d0, 5)),
                ("d1", &bin(d1, 5)),
            ],
        );
        assert_eq!(got["oa"], bin(!a & 3, 2));
        assert_eq!(got["ob"], bin((b + 1) & 15, 4));
        assert_eq!(got["oc"], bin((c & 1) << 1 | c >> 1, 2), "c = {c}");
        assert_eq!(got["od0"], bin(d0, 5));
        assert_eq!(got["od1"], bin(d1, 5));
        assert_eq!(got["y"], bin(b ^ (c & 1), 4));
    }
}

#[test]
fn an_unpacked_struct_port_of_the_top_is_named_by_its_leaves() {
    let m = ok("hier_struct_port_top");
    let mut names: Vec<String> = top(&m).ports.iter().map(|p| p.name.to_string()).collect();
    names.sort();
    assert_eq!(
        names,
        [
            "o.a",
            "o.b[0][3:0]",
            "o.b[1][3:0]",
            "s.a",
            "s.b[0][3:0]",
            "s.b[1][3:0]",
            "y[3:0]"
        ]
    );
    let ins = [("s.b[0]", "0101"), ("s.b[1]", "1100")];
    let got = run(&m, &[&ins[..], &[("s.a", "1")]].concat());
    assert_eq!(got["y"], "0101");
    // Each output leaf carries the bits of its own member.
    assert_eq!(got["o.a"], "0");
    assert_eq!(got["o.b[0]"], "1100");
    assert_eq!(got["o.b[1]"], "0100");
    assert_eq!(out(&m, &[&ins[..], &[("s.a", "0")]].concat(), "y"), "1100");
}

#[test]
fn windows_of_a_computed_element_outside_it_write_only_the_bits_inside_11_5_1() {
    let m = ok("array_write_elem_clip");
    // i = 0 writes bits 3:0, i = 1 the bits 7:6 of the window 9:6 (v[5:4]), i = 2 nothing.
    let v = "111110100110";
    let want = "10000110";
    for a in ["0", "1"] {
        let got = run(&m, &[("a", a), ("v", v)]);
        let (w0, w1) = if a == "0" {
            (want, "00000000")
        } else {
            ("00000000", want)
        };
        assert_eq!(got["o0"], w0, "a = {a}");
        assert_eq!(got["o1"], w1, "a = {a}");
    }
}

#[test]
fn an_array_of_unpacked_structs_port_is_named_by_its_leaves() {
    let m = ok("hier_struct_port_arr");
    let mut names: Vec<String> = top(&m).ports.iter().map(|p| p.name.to_string()).collect();
    names.sort();
    assert_eq!(
        names,
        ["a[0].c", "a[0].d[1:0]", "a[1].c", "a[1].d[1:0]", "y[2:0]"]
    );
    let got = out(
        &m,
        &[
            ("a[0].c", "1"),
            ("a[0].d", "00"),
            ("a[1].c", "0"),
            ("a[1].d", "10"),
        ],
        "y",
    );
    assert_eq!(got, "110");
}

#[test]
fn an_inout_unpacked_struct_port_stays_refused() {
    // The port is a wire: logic that reads it is refused, at the read.
    let d = err("hier_struct_port_inout");
    assert_eq!(*d[0].code(), EQV0197, "{d:?}");
    assert!(
        d[0].message.contains("`s` is an inout port"),
        "{}",
        d[0].message
    );
    assert!(
        d[0].message.ends_with("hier_struct_port_inout.sv:10:14"),
        "{}",
        d[0].message
    );
}

// ---- negative controls and refusals ----

#[test]
fn index_off_by_one_differs() {
    let m = ok("array_neg");
    let ins = [
        ("i", "01"),
        ("a", "00000001"),
        ("b", "00000010"),
        ("c", "00000011"),
        ("d", "00000100"),
    ];
    let got = run(&m, &ins);
    assert_eq!(got["same"], "00000010");
    assert_eq!(got["off"], "00000011");
}

#[test]
fn range_reversed_differs() {
    let m = ok("array_neg");
    let ins = [
        ("i", "01"),
        ("a", "00000001"),
        ("b", "00000010"),
        ("c", "00000011"),
        ("d", "00000100"),
    ];
    let got = run(&m, &ins);
    // f[0:3] and r[3:0] with r = f: r[3] = f[0], so r[1] = f[2].
    assert_eq!(got["fwd"], "00000010");
    assert_eq!(got["rev"], "00000011");
}

#[test]
fn inout_array_port_is_eqv0133() {
    let d = err("array_inout");
    assert_eq!(*d[0].code(), EQV0133, "{d:?}");
    assert!(d[0].message.contains("bus"), "{d:?}");
}

// ---- cost ----

fn nodes(name: &str) -> usize {
    top(&ok(name)).nodes.len()
}

/// A write through a computed index into an array of `D` rows, unpacked or packed, is one select
/// for each row: `O(D)` nodes of the width of a row, `O(D * W)` bits, never one select for each
/// bit of the array.
#[test]
fn dynamic_write_costs_one_select_per_row() {
    let (n8, n16, n32) = (
        nodes("array_scale_d8"),
        nodes("array_scale_d16"),
        nodes("array_scale_d32"),
    );
    eprintln!("nodes: D=8 {n8}, D=16 {n16}, D=32 {n32}");
    // Doubling the depth doubles the nodes (a constant part for the ports and the reads).
    for (small, big) in [(n8, n16), (n16, n32)] {
        let ratio = big as f64 / small as f64;
        assert!((1.7..=2.3).contains(&ratio), "{small} -> {big}: {ratio}");
    }
    // A bounded number of nodes per row for both arrays together.
    assert!(n32 <= 32 * 26, "{n32} nodes for 32 rows");
    // The nodes do not depend on the width of a row.
    let w32 = nodes("array_scale_d16w32");
    assert!(w32 <= n16 + 8, "{n16} nodes at 8 bits, {w32} at 32");
}

fn read_nodes(name: &str) -> usize {
    top(&ok(name)).nodes.len()
}

/// The AND gates of the four-state blast of the top module.
fn read_gates(name: &str) -> usize {
    let m = ok(name);
    let module = top(&m);
    let mut aig = AigBuilder::new();
    let mut inputs = BTreeMap::new();
    for p in module.ports.iter().filter(|p| p.dir == Dir::In) {
        let key = p.name.key();
        let xl: Vec<XLit> = (0..module.sigs[p.sig.index()].width)
            .map(|i| XLit {
                v: aig.input(format!("{key}[{i}].v")),
                x: aig.input(format!("{key}[{i}].x")),
            })
            .collect();
        inputs.insert(p.sig, xl);
    }
    blast::comb(
        module,
        Encoding::Dual,
        &Rules::exact(),
        &mut aig,
        &inputs,
        false,
    )
    .unwrap();
    aig.finish().unwrap().num_ands()
}

/// A read through a computed index of `N` rows is one select over the rows: `O(N)` nodes of the
/// width of a row, `O(N * W)` gates, and no growth with the width beyond the width itself.
#[test]
fn computed_index_read_costs_one_select_per_row() {
    let (n8, n16, n32) = (
        read_nodes("array_rscale_d8"),
        read_nodes("array_rscale_d16"),
        read_nodes("array_rscale_d32"),
    );
    let (g8, g16, g32, g16w) = (
        read_gates("array_rscale_d8"),
        read_gates("array_rscale_d16"),
        read_gates("array_rscale_d32"),
        read_gates("array_rscale_d16w32"),
    );
    eprintln!(
        "read nodes: N=8 {n8}, N=16 {n16}, N=32 {n32}; gates: {g8}, {g16}, {g32}; N=16 W=32 {g16w}"
    );
    for (small, big) in [(n8, n16), (n16, n32)] {
        let ratio = big as f64 / small as f64;
        assert!((1.7..=2.3).contains(&ratio), "nodes {small} -> {big}");
    }
    for (small, big) in [(g8, g16), (g16, g32)] {
        let ratio = big as f64 / small as f64;
        assert!((1.7..=2.5).contains(&ratio), "gates {small} -> {big}");
    }
    assert!(n32 <= 32 * 10, "{n32} nodes for 32 rows");
    // Four times the width: about four times the gates, not sixteen.
    assert!(g16w <= g16 * 5, "{g16} gates at 8 bits, {g16w} at 32");
    assert_eq!(read_nodes("array_rscale_d16w32"), n16);
}

#[test]
fn a_positional_pattern_orders_the_elements_by_declaration_for_both_ranges() {
    let m = ok("array_pattern_order");
    let ins = [("a", "0001"), ("b", "0010"), ("c", "0100"), ("d", "1000")];
    // [0:3]: the first declared element is index 0; [3:0]: it is index 3
    assert_eq!(out(&m, &ins, "asc0"), "0001");
    assert_eq!(out(&m, &ins, "asc3"), "1000");
    assert_eq!(out(&m, &ins, "desc3"), "0001");
    assert_eq!(out(&m, &ins, "desc0"), "1000");
}

#[test]
fn an_assign_driven_index_read_in_a_block_is_defined() {
    let m = ok("array_order_assign");
    for (s, want) in [10u32, 20, 30, 40].iter().enumerate() {
        let s = bin(s as u32, 2);
        assert_eq!(out(&m, &[("s", &s)], "y"), bin(*want, 32), "s = {s}");
    }
}

#[test]
fn an_assign_driven_index_with_an_x_bit_reads_x() {
    let m = ok("array_order_x");
    for s in ["00", "01", "10", "11"] {
        assert_eq!(out(&m, &[("s", s)], "y"), "x".repeat(32), "s = {s}");
    }
}

#[test]
fn a_for_header_variable_written_by_its_initial_value_only_is_a_write_of_the_block() {
    let m = ok("array_order_loop");
    assert_eq!(out(&m, &[("s", "0110")], "y"), "1001");
}

#[test]
fn bits_a_block_reads_of_its_own_variable_driven_with_x_elsewhere_read_x() {
    let m = ok("array_order_self");
    for s in ["00", "01", "10", "11"] {
        assert_eq!(out(&m, &[("s", s)], "y"), "x".repeat(32), "s = {s}");
    }
}

#[test]
fn a_cycle_between_blocks_keeps_the_order_after_it() {
    let m = ok("array_order_cycle");
    for (s, want) in [10u32, 20, 30, 40].iter().enumerate() {
        let s = bin(s as u32, 2);
        let o = run(&m, &[("s", &s)]);
        assert_eq!(o["o"], s, "s = {s}");
        assert_eq!(o["y"], bin(*want, 32), "s = {s}");
    }
}

#[test]
fn power_of_two_with_a_variable_exponent_follows_table_11_4() {
    let m = ok("power_var");
    for e in 0..16u32 {
        let et = bin(e, 4);
        let ins = [("e", et.as_str()), ("se", et.as_str())];
        // Unsigned exponent: 1 << e in 8 bits, 0 when the 1 is shifted out.
        let want = if e < 8 { 1u32 << e } else { 0 };
        assert_eq!(out(&m, &ins, "p_u"), bin(want, 8), "e = {e}");
        assert_eq!(
            out(&m, &ins, "p_base_s"),
            bin(want, 8),
            "signed base, e = {e}"
        );
        // Signed exponent: negative gives 0 (base other than 0, 1 and -1), else 2 ** se. In 16
        // bits a negative exponent read as unsigned would give 2 ** (e) != 0 for e in 8..16.
        let want_s = if e < 8 { 1u32 << e } else { 0 };
        assert_eq!(out(&m, &ins, "p_s"), bin(want_s, 16), "se = {e}");
        // 4 bits: 2 ** 3 = 8, and 2 ** 4 and above wrap to 0.
        let want_n = if e < 4 { (1u32 << e) & 0xf } else { 0 };
        assert_eq!(out(&m, &ins, "p_narrow"), bin(want_n, 4), "e = {e}");
    }
}

#[test]
fn power_of_two_with_an_exponent_with_an_x_bit_is_x() {
    let m = ok("power_var");
    for s in 0..4u32 {
        let st = bin(s, 2);
        assert_eq!(out(&m, &[("s", st.as_str())], "p_x"), "xxxxxxxx", "s = {s}");
        // A negative signed exponent with an x bit is x as well, not 0.
        assert_eq!(
            out(&m, &[("s", st.as_str())], "p_sx"),
            "xxxxxxxx",
            "s = {s}"
        );
    }
}

#[test]
fn power_of_another_base_with_a_variable_exponent_is_eqv0159() {
    let d = err("power_var_other");
    assert_eq!(*d[0].code(), EQV0159, "{d:?}");
    assert!(
        d[0].message
            .ends_with("variable exponent at power_var_other.sv:6:25"),
        "{}",
        d[0].message
    );
}

#[test]
fn a_case_with_a_constant_selector_runs_the_matching_item_only() {
    let m = ok("case_const_selector");
    for a in 0..16u32 {
        let at = bin(a, 4);
        let ins = [("a", at.as_str())];
        assert_eq!(out(&m, &ins, "y"), bin(a, 4), "a = {a}");
        // Assigned in the live item only: no latch.
        assert_eq!(out(&m, &ins, "z"), bin(!a & 0xf, 4), "a = {a}");
        // The wildcard item `3'b1?1` matches 3'b101.
        assert_eq!(out(&m, &ins, "w"), bin(a, 4), "a = {a}");
        // No item matches 2'b11: the default runs.
        assert_eq!(out(&m, &ins, "v"), bin((a + 1) & 0xf, 4), "a = {a}");
        // The first matching item wins over a later one, and a default placed first does not.
        assert_eq!(out(&m, &ins, "o"), bin(1, 4), "a = {a}");
        // A range item of `case inside` matches.
        assert_eq!(out(&m, &ins, "r"), bin(!a & 0xf, 4), "a = {a}");
    }
}

#[test]
fn a_level_sensitive_event_list_is_combinational() {
    let m = ok("level_event");
    for a in 0..16u32 {
        for b in [0u32, 5, 10, 15] {
            let (at, bt) = (bin(a, 4), bin(b, 4));
            let ins = [("a", at.as_str()), ("b", bt.as_str())];
            assert_eq!(out(&m, &ins, "y"), bin(a & b, 4), "a = {a}, b = {b}");
            // The list names a only, and the block still reads b at once.
            assert_eq!(out(&m, &ins, "z"), bin(a | b, 4), "a = {a}, b = {b}");
        }
    }
}

#[test]
fn a_case_or_if_on_an_x_selector_stores_a_two_state_value_with_its_x() {
    let m = ok("two_state_select_x");
    for s in 0..4u32 {
        let st = bin(s, 2);
        let ins = [("s", st.as_str())];
        // Bits the items differ in are x, the bits they agree on keep their value.
        let want_case = if s >> 1 == 0 { "1x10" } else { "x111" };
        assert_eq!(out(&m, &ins, "y_case"), want_case, "s = {s}");
        assert_eq!(out(&m, &ins, "y_if"), "1x10", "s = {s}");
        // The function: {12, 14} merge to 11x0, {3, 7} to 0x11.
        let want_fn = if s >> 1 == 0 { "11x0" } else { "0x11" };
        assert_eq!(out(&m, &ins, "y_fn"), want_fn, "s = {s}");
    }
    // A selector that is defined reads the item.
    for (t, want) in [(0u32, 3u32), (1, 5), (2, 9), (3, 12)] {
        let tt = bin(t, 2);
        assert_eq!(
            out(&m, &[("t", tt.as_str())], "y_def"),
            bin(want, 4),
            "t = {t}"
        );
    }
}

/// The merge of two equal-width values: the bits they agree on, x elsewhere.
fn mrg(a: &str, b: &str) -> String {
    a.chars()
        .zip(b.chars())
        .map(|(x, y)| if x == y && x != 'x' { x } else { 'x' })
        .collect()
}

#[test]
fn a_conditional_on_an_x_condition_into_a_two_state_result_keeps_the_x() {
    let m = ok("two_state_cond_x");
    for (a, b) in [
        (0b1010u32, 0b1110u32),
        (0b0101, 0b0101),
        (0b1111, 0b0000),
        (0b0011, 0b0001),
    ] {
        let (at, bt) = (bin(a, 4), bin(b, 4));
        let ins = [("s", "00"), ("a", at.as_str()), ("b", bt.as_str())];
        // The bits the arms agree on keep their value, the others are x.
        let want = mrg(&at, &bt);
        for name in ["y_net", "y_blk", "y_ret", "y_arg"] {
            assert_eq!(out(&m, &ins, name), want, "{name}, a = {a}, b = {b}");
        }
        // Four-state arms: the same value.
        let lt = bin(a ^ 0b0110, 4);
        let ins_l = [
            ("s", "00"),
            ("la", at.as_str()),
            ("lb", bt.as_str()),
            ("lc", lt.as_str()),
        ];
        assert_eq!(out(&m, &ins_l, "y_log"), want, "log, a = {a}, b = {b}");
        assert_eq!(
            out(&m, &ins_l, "y_nest"),
            mrg(&want, &lt),
            "nest, a = {a}, b = {b}"
        );
        // A defined condition reads the arm.
        for (t, w) in [("1", a), ("0", b)] {
            let ins = [("t", t), ("a", at.as_str()), ("b", bt.as_str())];
            assert_eq!(out(&m, &ins, "y_def"), bin(w, 4), "t = {t}");
        }
    }
}
