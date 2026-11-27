//! The lowering of the Word IR to the Bit IR: the rule of each op family, the names of
//! elements, library cells, tri-state ports, region tags, the codes and the determinism.
//!
//! Most tests build a Word IR, lower it, verify the Bit IR and run `self_check`, which compares
//! every value with the reference evaluator on random patterns. A test of structure then reads
//! the Bit IR itself.

#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    reason = "tests; a, b, c, d are operands"
)]

use std::collections::BTreeSet;
use std::sync::{Arc, OnceLock};

use sc_api::diag::{Diagnostic, Severity};
use sc_bit::{BModuleId, BitIr, Lit, NodeKind, SetReset};
use sc_check::{Patterns, comb_cut, simulate};
use sc_core::id::DpRegionId;
use sc_db::library::ArcKind;
use sc_db::{Db, DpRegionTable, LibSet, LoadedLib};
use sc_kernel::determinism_check;
use sc_libbuild::{LibInputs, SourceFile, build};
use sc_synth::lower::check::self_check;
use sc_synth::{DontUse, LowerOpts, Lowered, MatchLib, lower};
use sc_word::{
    Bits, OpId, OpKind, OpSpec, Reset, ResetKind, ValueId, VerifyOptions, WModuleId, WordIr, verify,
};

// ---- the library ------------------------------------------------------------------------------

fn file(path: &std::path::Path) -> SourceFile {
    SourceFile {
        bytes: std::fs::read(path).unwrap(),
        path: path.display().to_string(),
    }
}

fn sky130() -> &'static LibSet {
    static S: OnceLock<LibSet> = OnceLock::new();
    S.get_or_init(|| {
        let dir = sc_testdata::sky130_hd();
        let mut cells: Vec<_> = std::fs::read_dir(dir.join("cells"))
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| p.extension().is_some_and(|e| e == "lef"))
            .collect();
        cells.sort();
        let inputs = LibInputs {
            liberty: file(&dir.join("sky130_fd_sc_hd__tt_025C_1v80.lib")),
            tech_lef: file(&dir.join("sky130_fd_sc_hd__nom.tlef")),
            cell_lefs: cells.iter().map(|p| file(p)).collect(),
        };
        let built = build(&inputs, "test").unwrap();
        let lib = LoadedLib {
            path: "sky130".to_owned(),
            digest: [0; 32],
            library: Arc::new(built.library),
        };
        LibSet::from_libraries("tt", vec![lib]).unwrap()
    })
}

fn match_lib() -> &'static MatchLib {
    static M: OnceLock<MatchLib> = OnceLock::new();
    M.get_or_init(|| MatchLib::new(sky130(), &DontUse::none()).unwrap())
}

const DLCLKP: &str = "sky130_fd_sc_hd__dlclkp_1";

/// Lowering options that keep every register control on the flop, whatever the library:
/// these tests pin the lowering of the controls themselves.
fn every_control() -> LowerOpts {
    LowerOpts {
        carriers: Some(sc_synth::Carriers::all()),
        ..LowerOpts::default()
    }
}

// ---- building Word IR -------------------------------------------------------------------------

fn value(ir: &WordIr, op: OpId) -> ValueId {
    ValueId::new(ir.op_results(op).start)
}

fn input(ir: &mut WordIr, m: WModuleId, name: &str, width: u32) -> ValueId {
    let op = ir
        .add_op(m, OpSpec::Input { name, width }, None, None)
        .unwrap();
    value(ir, op)
}

fn output(ir: &mut WordIr, m: WModuleId, name: &str, v: ValueId) {
    ir.add_op(m, OpSpec::Output { name, value: v }, None, None)
        .unwrap();
}

fn nary(ir: &mut WordIr, m: WModuleId, kind: OpKind, args: &[ValueId]) -> ValueId {
    let op = ir
        .add_op(m, OpSpec::Nary { kind, args }, None, None)
        .unwrap();
    value(ir, op)
}

fn output_of(ir: &mut WordIr, m: WModuleId, name: &str, op: OpId) {
    let v = value(ir, op);
    output(ir, m, name, v);
}

fn nary_of(ir: &mut WordIr, m: WModuleId, kind: OpKind, a: ValueId, op: OpId) -> ValueId {
    let b = value(ir, op);
    nary(ir, m, kind, &[a, b])
}

fn konst(ir: &mut WordIr, m: WModuleId, width: u32, v: u64) -> ValueId {
    let bits = Bits::from_u64(width, v).unwrap();
    let op = ir.add_op(m, OpSpec::Const(&bits), None, None).unwrap();
    value(ir, op)
}

fn slice(ir: &mut WordIr, m: WModuleId, a: ValueId, low: u32, width: u32) -> ValueId {
    let op = ir
        .add_op(m, OpSpec::Slice { a, low, width }, None, None)
        .unwrap();
    value(ir, op)
}

fn mux(ir: &mut WordIr, m: WModuleId, sel: ValueId, t: ValueId, f: ValueId) -> ValueId {
    let op = ir.add_op(m, OpSpec::Mux { sel, t, f }, None, None).unwrap();
    value(ir, op)
}

fn regions(n: u32) -> DpRegionTable {
    let mut db = Db::new();
    let mut t = db.begin();
    for i in 0..n {
        t.add_dp_region(&format!("r{i}"));
    }
    let _ = t.commit("regions");
    db.snapshot().design.dp_regions.clone()
}

fn errors(diags: &[Diagnostic]) -> Vec<&Diagnostic> {
    diags
        .iter()
        .filter(|d| d.severity() == Severity::Error)
        .collect()
}

fn codes(diags: &[Diagnostic]) -> Vec<&str> {
    diags.iter().map(|d| d.code().as_str()).collect()
}

fn texts(diags: &[Diagnostic]) -> Vec<(String, String)> {
    diags
        .iter()
        .map(|d| (d.code().as_str().to_owned(), d.message.clone()))
        .collect()
}

/// Lowers `ir` with the sky130 library, and checks the Word IR, the Bit IR and the lowering
/// against the evaluator.
fn lowered(ir: &WordIr) -> Lowered {
    let table = regions(4);
    let report = verify(ir, &table, &VerifyOptions::structural(1000));
    assert!(errors(&report.diags).is_empty(), "{:#?}", report.diags);
    let l = lower(ir, sky130(), match_lib(), &every_control()).unwrap_or_else(|d| panic!("{d:#?}"));
    let report = sc_bit::verify(&l.bit, &table);
    assert!(report.diags.is_empty(), "{:#?}", report.diags);
    let found = self_check(ir, &l, 8, 7).unwrap();
    assert!(found.is_empty(), "{found:#?}");
    l
}

fn lower_err(ir: &WordIr) -> Vec<Diagnostic> {
    lower(ir, sky130(), match_lib(), &every_control()).unwrap_err()
}

fn module(bit: &BitIr, name: &str) -> BModuleId {
    bit.modules()
        .into_iter()
        .find(|m| bit.module_name(*m) == name)
        .unwrap()
}

/// The longest path of AND and XOR nodes below `l`.
fn depth(bit: &BitIr, l: Lit) -> u32 {
    match bit.node_kind(l.node()) {
        NodeKind::And | NodeKind::Xor => {
            let [a, b] = bit.fanins(l.node());
            1 + depth(bit, a).max(depth(bit, b))
        }
        _ => 0,
    }
}

fn count(bit: &BitIr, m: BModuleId, kind: NodeKind) -> usize {
    bit.nodes_of(m)
        .into_iter()
        .filter(|n| bit.node_kind(*n) == kind)
        .count()
}

/// The driver of output bit `k` of port `name`.
fn driver(bit: &BitIr, m: BModuleId, name: &str, k: u32) -> Lit {
    bit.ports_of(m)
        .into_iter()
        .map(|p| bit.port_info(p))
        .find(|i| bit.str(i.name) == name && i.bit == k)
        .map(|i| Lit::from_raw(i.driver))
        .unwrap()
}

// ---- logic ------------------------------------------------------------------------------------

#[test]
fn logic_ops_match_eval() {
    for n in 2..=5usize {
        let mut ir = WordIr::new();
        let m = ir.add_module("top").unwrap();
        let ins: Vec<ValueId> = (0..n)
            .map(|i| input(&mut ir, m, &format!("i{i}"), 3))
            .collect();
        for (name, kind) in [
            ("and", OpKind::And),
            ("or", OpKind::Or),
            ("xor", OpKind::Xor),
        ] {
            let v = nary(&mut ir, m, kind, &ins);
            output(&mut ir, m, name, v);
        }
        let inv = nary(&mut ir, m, OpKind::Not, &ins[..1]);
        output(&mut ir, m, "not", inv);
        let l = lowered(&ir);
        // An n-input gate is n - 1 two-input gates per bit: the AND and the OR share the
        // node kind, the XOR is made of XOR nodes.
        let top = module(&l.bit, "top");
        assert_eq!(count(&l.bit, top, NodeKind::Xor), 3 * (n - 1), "n = {n}");
        assert_eq!(
            count(&l.bit, top, NodeKind::And),
            3 * 2 * (n - 1),
            "n = {n}"
        );
    }
}

#[test]
fn logic_ops_fold_constants_and_repeats() {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let a = input(&mut ir, m, "a", 2);
    let ones = konst(&mut ir, m, 2, 3);
    let zero = konst(&mut ir, m, 2, 0);
    let x = nary(&mut ir, m, OpKind::And, &[a, ones]);
    let y = nary(&mut ir, m, OpKind::Or, &[a, zero]);
    let z = nary(&mut ir, m, OpKind::Xor, &[a, a]);
    output(&mut ir, m, "x", x);
    output(&mut ir, m, "y", y);
    output(&mut ir, m, "z", z);
    let l = lowered(&ir);
    let top = module(&l.bit, "top");
    // `a & 1`, `a | 0` and `a ^ a` need no node.
    assert_eq!(count(&l.bit, top, NodeKind::And), 0);
    assert_eq!(count(&l.bit, top, NodeKind::Xor), 0);
    assert_eq!(driver(&l.bit, top, "z", 1), Lit::FALSE);
}

#[test]
fn reductions_are_balanced() {
    for (width, want) in [(2u32, 1u32), (5, 3), (8, 3), (9, 4), (16, 4), (33, 6)] {
        let mut ir = WordIr::new();
        let m = ir.add_module("top").unwrap();
        let a = input(&mut ir, m, "a", width);
        for (name, kind) in [
            ("all", OpKind::AndR),
            ("any", OpKind::OrR),
            ("par", OpKind::XorR),
        ] {
            let v = nary(&mut ir, m, kind, &[a]);
            output(&mut ir, m, name, v);
        }
        let l = lowered(&ir);
        let top = module(&l.bit, "top");
        for name in ["all", "any", "par"] {
            assert_eq!(
                depth(&l.bit, driver(&l.bit, top, name, 0)),
                want,
                "{name} of {width} bits"
            );
        }
    }
    // A chain over 8 bits would be 7 deep: the test fails for one.
}

#[test]
fn n_ary_trees_are_balanced() {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let ins: Vec<ValueId> = (0..7)
        .map(|i| input(&mut ir, m, &format!("i{i}"), 1))
        .collect();
    let v = nary(&mut ir, m, OpKind::And, &ins);
    output(&mut ir, m, "y", v);
    let l = lowered(&ir);
    let top = module(&l.bit, "top");
    assert_eq!(depth(&l.bit, driver(&l.bit, top, "y", 0)), 3);
}

// ---- bits -------------------------------------------------------------------------------------

#[test]
fn bit_moves_match_eval() {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let a = input(&mut ir, m, "a", 4);
    let b = input(&mut ir, m, "b", 3);
    let s = slice(&mut ir, m, a, 1, 2);
    let c = nary(&mut ir, m, OpKind::Concat, &[b, a, s]);
    output(&mut ir, m, "c", c);
    let r = ir
        .add_op(m, OpSpec::Replicate { a: b, count: 3 }, None, None)
        .unwrap();
    output_of(&mut ir, m, "r", r);
    for (name, kind) in [("z", OpKind::Zext), ("s", OpKind::Sext)] {
        let e = ir
            .add_op(
                m,
                OpSpec::Ext {
                    kind,
                    a: b,
                    width: 8,
                },
                None,
                None,
            )
            .unwrap();
        output_of(&mut ir, m, name, e);
    }
    let l = lowered(&ir);
    let top = module(&l.bit, "top");
    // No node is made.
    assert_eq!(l.bit.nodes_of(top).len(), 7);
    // The first operand of a `concat` is the most significant: bits 0 and 1 are the slice.
    let a0 = driver(&l.bit, top, "c", 0);
    assert_eq!(a0, l.map.get(a).unwrap()[1]);
    assert_eq!(driver(&l.bit, top, "c", 2), l.map.get(a).unwrap()[0]);
    assert_eq!(driver(&l.bit, top, "c", 6), l.map.get(b).unwrap()[0]);
    // `sext` copies the sign bit, `zext` fills with 0.
    assert_eq!(driver(&l.bit, top, "s", 7), l.map.get(b).unwrap()[2]);
    assert_eq!(driver(&l.bit, top, "z", 7), Lit::FALSE);
}

#[test]
fn dontcare_is_zero_with_one_note_per_module() {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let a = input(&mut ir, m, "a", 4);
    let d1 = ir
        .add_op(m, OpSpec::DontCare { width: 4 }, None, None)
        .unwrap();
    let d2 = ir
        .add_op(m, OpSpec::DontCare { width: 2 }, None, None)
        .unwrap();
    let x = nary_of(&mut ir, m, OpKind::Xor, a, d1);
    output(&mut ir, m, "x", x);
    output_of(&mut ir, m, "d", d2);
    let other = ir.add_module("other").unwrap();
    let o = input(&mut ir, other, "o", 1);
    output(&mut ir, other, "o2", o);
    let l = lowered(&ir);
    let notes: Vec<_> = l
        .diags
        .iter()
        .filter(|d| d.code().as_str() == "SYN0102")
        .collect();
    assert_eq!(notes.len(), 1, "{:?}", l.diags);
    assert_eq!(notes[0].severity(), Severity::Note);
    assert!(
        notes[0].message.contains("module top") && notes[0].message.contains("6 bits"),
        "{}",
        notes[0].message
    );
    let top = module(&l.bit, "top");
    assert_eq!(driver(&l.bit, top, "d", 1), Lit::FALSE);
}

// ---- don't-care arms of a select --------------------------------------------------------------

fn dc(ir: &mut WordIr, m: WModuleId, width: u32) -> ValueId {
    let op = ir
        .add_op(m, OpSpec::DontCare { width }, None, None)
        .unwrap();
    value(ir, op)
}

#[test]
fn a_select_arm_of_dontcare_bits_takes_the_other_arm() {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let s = input(&mut ir, m, "s", 1);
    let a = input(&mut ir, m, "a", 4);
    let d = dc(&mut ir, m, 4);
    let f = mux(&mut ir, m, s, a, d);
    let r = mux(&mut ir, m, s, d, a);
    output(&mut ir, m, "f", f);
    output(&mut ir, m, "r", r);
    let l = lowered(&ir);
    let top = module(&l.bit, "top");
    // The note counts the bits where a select took the other arm: two selects of four bits.
    let notes: Vec<_> = l
        .diags
        .iter()
        .filter(|d| d.code().as_str() == "SYN0129")
        .collect();
    assert_eq!(notes.len(), 1, "{:?}", l.diags);
    assert_eq!(notes[0].severity(), Severity::Note);
    assert!(notes[0].message.contains("8 bits"), "{}", notes[0].message);
    // No gate, and each output bit is the bit of `a` itself.
    assert_eq!(count(&l.bit, top, NodeKind::And), 0);
    for k in 0..4 {
        let want = l.map.get(a).unwrap()[k as usize];
        assert_eq!(driver(&l.bit, top, "f", k), want);
        assert_eq!(driver(&l.bit, top, "r", k), want);
    }
}

#[test]
fn only_the_dontcare_bits_of_an_arm_are_dropped() {
    // t = {a[1:0], dc2}, f = b: the two high bits are muxes, the two low bits are `b`.
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let s = input(&mut ir, m, "s", 1);
    let a = input(&mut ir, m, "a", 2);
    let b = input(&mut ir, m, "b", 4);
    let d = dc(&mut ir, m, 2);
    let t = nary(&mut ir, m, OpKind::Concat, &[a, d]);
    let y = mux(&mut ir, m, s, t, b);
    output(&mut ir, m, "y", y);
    // The same through a slice of a wider don't care.
    let wide = dc(&mut ir, m, 6);
    let sl = slice(&mut ir, m, wide, 1, 4);
    let y2 = mux(&mut ir, m, s, b, sl);
    output(&mut ir, m, "y2", y2);
    let l = lowered(&ir);
    let top = module(&l.bit, "top");
    assert_eq!(count(&l.bit, top, NodeKind::And), 3 * 2);
    let bb = l.map.get(b).unwrap().to_vec();
    for k in 0..2 {
        assert_eq!(driver(&l.bit, top, "y", k), bb[k as usize]);
    }
    for k in 0..4 {
        assert_eq!(driver(&l.bit, top, "y2", k), bb[k as usize]);
    }
}

#[test]
fn a_select_of_two_dontcare_arms_is_zero_and_a_known_arm_is_kept() {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let s = input(&mut ir, m, "s", 1);
    let d1 = dc(&mut ir, m, 3);
    let d2 = dc(&mut ir, m, 3);
    let both = mux(&mut ir, m, s, d1, d2);
    // A zero is a known arm, not a don't care.
    let zero = konst(&mut ir, m, 3, 0);
    let a = input(&mut ir, m, "a", 3);
    let known = mux(&mut ir, m, s, a, zero);
    // A select of a select: the inner don't care survives the outer one.
    let a2 = input(&mut ir, m, "a2", 3);
    let outer = mux(&mut ir, m, s, a2, both);
    output(&mut ir, m, "both", both);
    output(&mut ir, m, "known", known);
    output(&mut ir, m, "outer", outer);
    let l = lowered(&ir);
    let top = module(&l.bit, "top");
    for k in 0..3 {
        assert_eq!(driver(&l.bit, top, "both", k), Lit::FALSE);
        assert_eq!(
            driver(&l.bit, top, "outer", k),
            l.map.get(a2).unwrap()[k as usize]
        );
    }
    // `s & a` per bit: one AND each, so the zero arm is not mistaken for a don't care.
    assert_eq!(count(&l.bit, top, NodeKind::And), 3);
}

#[test]
fn dontcare_bits_pass_through_replicate_and_extensions_only() {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let s = input(&mut ir, m, "s", 1);
    let a3 = input(&mut ir, m, "a3", 3);
    let b4 = input(&mut ir, m, "b4", 4);
    // replicate: three open bits.
    let d1 = dc(&mut ir, m, 1);
    let rep = ir
        .add_op(m, OpSpec::Replicate { a: d1, count: 3 }, None, None)
        .unwrap();
    let rep = value(&ir, rep);
    let y_rep = mux(&mut ir, m, s, rep, a3);
    // zext: two open bits, two known zeros.
    let d2 = dc(&mut ir, m, 2);
    let z = ir
        .add_op(
            m,
            OpSpec::Ext {
                kind: OpKind::Zext,
                a: d2,
                width: 4,
            },
            None,
            None,
        )
        .unwrap();
    let z = value(&ir, z);
    let with_zeros = mux(&mut ir, m, s, z, b4);
    // sext: the sign bit is open, so the four bits are.
    let d3 = dc(&mut ir, m, 2);
    let e = ir
        .add_op(
            m,
            OpSpec::Ext {
                kind: OpKind::Sext,
                a: d3,
                width: 4,
            },
            None,
            None,
        )
        .unwrap();
    let e = value(&ir, e);
    let with_sign = mux(&mut ir, m, s, e, b4);
    // Ops that are not bit moves do not pass the open bits on: `and` of an open value with an
    // input is a known 0 in the Bit IR, and `icmp` of an open value is a bit of logic.
    let d4 = dc(&mut ir, m, 3);
    let an = nary(&mut ir, m, OpKind::And, &[d4, a3]);
    let y_and = mux(&mut ir, m, s, an, a3);
    let d5 = dc(&mut ir, m, 3);
    let cmp = ir
        .add_op(
            m,
            OpSpec::Icmp {
                pred: sc_word::Pred::Eq,
                a: d5,
                b: a3,
            },
            None,
            None,
        )
        .unwrap();
    let cmp = value(&ir, cmp);
    let i1 = input(&mut ir, m, "i1", 1);
    let y_cmp = mux(&mut ir, m, s, cmp, i1);
    for (n, v) in [
        ("rep", y_rep),
        ("zext", with_zeros),
        ("sext", with_sign),
        ("and", y_and),
        ("cmp", y_cmp),
    ] {
        output(&mut ir, m, n, v);
    }
    let l = lowered(&ir);
    let top = module(&l.bit, "top");
    let (a, b) = (
        l.map.get(a3).unwrap().to_vec(),
        l.map.get(b4).unwrap().to_vec(),
    );
    for k in 0..3 {
        assert_eq!(driver(&l.bit, top, "rep", k), a[k as usize]);
        assert_ne!(driver(&l.bit, top, "and", k), a[k as usize]);
    }
    for k in 0..2 {
        assert_eq!(driver(&l.bit, top, "zext", k), b[k as usize]);
    }
    for k in 2..4 {
        // The known zero is a real arm: `!s & b`.
        assert_ne!(driver(&l.bit, top, "zext", k), b[k as usize]);
    }
    for k in 0..4 {
        assert_eq!(driver(&l.bit, top, "sext", k), b[k as usize]);
    }
    assert_ne!(driver(&l.bit, top, "cmp", 0), l.map.get(i1).unwrap()[0]);
}

// ---- selects ----------------------------------------------------------------------------------

#[test]
fn mux_chain_priority() {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let s: Vec<ValueId> = (0..3)
        .map(|i| input(&mut ir, m, &format!("s{i}"), 1))
        .collect();
    let d: Vec<ValueId> = (0..4)
        .map(|i| input(&mut ir, m, &format!("d{i}"), 3))
        .collect();
    // if s0 then d0 else if s1 then d1 else if s2 then d2 else d3.
    let m2 = mux(&mut ir, m, s[2], d[2], d[3]);
    let m1 = mux(&mut ir, m, s[1], d[1], m2);
    let m0 = mux(&mut ir, m, s[0], d[0], m1);
    output(&mut ir, m, "y", m0);
    let l = lowered(&ir);
    let top = module(&l.bit, "top");
    // Three AND nodes per bit and mux.
    assert_eq!(count(&l.bit, top, NodeKind::And), 3 * 3 * 3);
    // The first select wins when all are set: read the Bit IR on the assignment of all ones.
    let cut = comb_cut(&l.bit, top);
    let ones = vec![true; cut.inputs.len()];
    let vals = simulate(&l.bit, top, &cut, &Patterns::from_bits(&ones)).unwrap();
    assert_eq!(vals.bit(driver(&l.bit, top, "y", 0), 0), Some(true));
    // With d0 = 0 and the others 1, y is 0 while s0 is set and 1 once it is cleared.
    let mut bits = vec![true; cut.inputs.len()];
    let row = |v: ValueId, k: usize| {
        let lit = l.map.get(v).unwrap()[k];
        cut.inputs
            .iter()
            .position(|(_, l)| l.node() == lit.node())
            .unwrap()
    };
    bits[row(d[0], 0)] = false;
    let y0 = driver(&l.bit, top, "y", 0);
    let at = |bits: &[bool]| {
        simulate(&l.bit, top, &cut, &Patterns::from_bits(bits))
            .unwrap()
            .bit(y0, 0)
            .unwrap()
    };
    assert!(!at(&bits));
    bits[row(s[0], 0)] = false;
    assert!(at(&bits));
}

#[test]
fn onehot_mux_and_or() {
    // The select is decoded from a 2-bit value, so every pattern is one-hot.
    let mut ir = WordIr::new();
    let m = ir.add_module("dec").unwrap();
    let x = input(&mut ir, m, "x", 2);
    let d: Vec<ValueId> = (0..4)
        .map(|i| input(&mut ir, m, &format!("d{i}"), 3))
        .collect();
    let x0 = slice(&mut ir, m, x, 0, 1);
    let x1 = slice(&mut ir, m, x, 1, 1);
    let n0 = nary(&mut ir, m, OpKind::Not, &[x0]);
    let n1 = nary(&mut ir, m, OpKind::Not, &[x1]);
    let s0 = nary(&mut ir, m, OpKind::And, &[n1, n0]);
    let s1 = nary(&mut ir, m, OpKind::And, &[n1, x0]);
    let s2 = nary(&mut ir, m, OpKind::And, &[x1, n0]);
    let s3 = nary(&mut ir, m, OpKind::And, &[x1, x0]);
    let sel = nary(&mut ir, m, OpKind::Concat, &[s3, s2, s1, s0]);
    let op = ir
        .add_op(m, OpSpec::OnehotMux { sel, data: &d }, None, None)
        .unwrap();
    output_of(&mut ir, m, "y", op);
    // The same select as a free input: the evaluator cares about one-hot patterns only.
    let m2 = ir.add_module("free").unwrap();
    let sel2 = input(&mut ir, m2, "sel", 4);
    let d2: Vec<ValueId> = (0..4)
        .map(|i| input(&mut ir, m2, &format!("d{i}"), 3))
        .collect();
    let op2 = ir
        .add_op(
            m2,
            OpSpec::OnehotMux {
                sel: sel2,
                data: &d2,
            },
            None,
            None,
        )
        .unwrap();
    output_of(&mut ir, m2, "y", op2);
    let l = lowered(&ir);
    // A select that is not one-hot gives the OR of the selected data: the AND-OR form.
    let free = module(&l.bit, "free");
    let cut = comb_cut(&l.bit, free);
    let mut bits = vec![false; cut.inputs.len()];
    let row = |v: ValueId, k: usize| {
        let lit = l.map.get(v).unwrap()[k];
        cut.inputs
            .iter()
            .position(|(_, l)| l.node() == lit.node())
            .unwrap()
    };
    // sel = 0b0101 selects d0 and d2; d0 = 0b001, d2 = 0b110.
    bits[row(sel2, 0)] = true;
    bits[row(sel2, 2)] = true;
    bits[row(d2[0], 0)] = true;
    bits[row(d2[2], 1)] = true;
    bits[row(d2[2], 2)] = true;
    let vals = simulate(&l.bit, free, &cut, &Patterns::from_bits(&bits)).unwrap();
    let y: Vec<bool> = (0..3)
        .map(|k| vals.bit(driver(&l.bit, free, "y", k), 0).unwrap())
        .collect();
    assert_eq!(y, [true, true, true]);
    assert_eq!(count(&l.bit, free, NodeKind::And), 3 * (4 + 3));
}

// ---- state ------------------------------------------------------------------------------------

fn reg(
    ir: &mut WordIr,
    m: WModuleId,
    name: &str,
    clk: ValueId,
    d: ValueId,
    en: Option<ValueId>,
    reset: Option<Reset>,
) -> ValueId {
    let op = ir
        .add_op(
            m,
            OpSpec::Reg {
                name,
                clk,
                d,
                en,
                reset,
            },
            None,
            None,
        )
        .unwrap();
    value(ir, op)
}

fn dff_info(bit: &BitIr, q: Lit) -> sc_bit::SeqInfo {
    bit.seq_info(bit.seq_of(q.node()).unwrap())
}

#[test]
fn reg_with_async_reset_and_enable() {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let clk = input(&mut ir, m, "clk", 1);
    let rst = input(&mut ir, m, "rst", 1);
    let en = input(&mut ir, m, "en", 1);
    let d = input(&mut ir, m, "d", 4);
    let init = konst(&mut ir, m, 4, 0b0101);
    let q = reg(
        &mut ir,
        m,
        "q[3:0]",
        clk,
        d,
        Some(en),
        Some(Reset {
            kind: ResetKind::Async,
            signal: rst,
            value: init,
        }),
    );
    output(&mut ir, m, "q", q);
    let l = lowered(&ir);
    let qs = l.map.get(q).unwrap();
    assert_eq!(qs.len(), 4);
    let (clk_l, rst_l, en_l) = (
        l.map.get(clk).unwrap()[0],
        l.map.get(rst).unwrap()[0],
        l.map.get(en).unwrap()[0],
    );
    for (k, lit) in qs.iter().enumerate() {
        let info = dff_info(&l.bit, *lit);
        assert_eq!(info.clk, Some(clk_l));
        assert_eq!(info.en, Some(en_l));
        assert_eq!(info.data, l.map.get(d).unwrap()[k]);
        let want = if k % 2 == 0 {
            SetReset::Set
        } else {
            SetReset::Reset
        };
        assert_eq!(info.async_ctrl, Some((rst_l, want)), "bit {k}");
        assert_eq!(info.sync_ctrl, None);
    }
}

#[test]
fn sync_reset_to_a_constant_and_to_a_value() {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let clk = input(&mut ir, m, "clk", 1);
    let rst = input(&mut ir, m, "rst", 1);
    let en = input(&mut ir, m, "en", 1);
    let d = input(&mut ir, m, "d", 2);
    let v = input(&mut ir, m, "v", 2);
    let c = konst(&mut ir, m, 2, 0b10);
    let qc = reg(
        &mut ir,
        m,
        "qc[1:0]",
        clk,
        d,
        None,
        Some(Reset {
            kind: ResetKind::Sync,
            signal: rst,
            value: c,
        }),
    );
    let qv = reg(
        &mut ir,
        m,
        "qv[1:0]",
        clk,
        d,
        Some(en),
        Some(Reset {
            kind: ResetKind::Sync,
            signal: rst,
            value: v,
        }),
    );
    output(&mut ir, m, "qc", qc);
    output(&mut ir, m, "qv", qv);
    let l = lowered(&ir);
    let rst_l = l.map.get(rst).unwrap()[0];
    let c_info = |k: usize| dff_info(&l.bit, l.map.get(qc).unwrap()[k]);
    assert_eq!(c_info(0).sync_ctrl, Some((rst_l, SetReset::Reset)));
    assert_eq!(c_info(1).sync_ctrl, Some((rst_l, SetReset::Set)));
    // A reset to a value that is not constant is a multiplexer in front of `d`, and the
    // enable becomes `en | rst`. The flop then takes `rst ? v : (en ? d : q)`.
    let top = module(&l.bit, "top");
    let cut = comb_cut(&l.bit, top);
    let pats = sc_check::patterns(3, u32::try_from(cut.inputs.len()).unwrap(), 2);
    let vals = simulate(&l.bit, top, &cut, &pats).unwrap();
    for k in 0..2usize {
        let q = l.map.get(qv).unwrap()[k];
        let info = dff_info(&l.bit, q);
        assert_eq!(info.sync_ctrl, None);
        assert_eq!(info.async_ctrl, None);
        let lit = |v: ValueId| l.map.get(v).unwrap()[k];
        for w in 0..2 {
            let get = |l: Lit| vals.word(l, w).unwrap();
            let next = (get(info.en.unwrap()) & get(info.data)) | (!get(info.en.unwrap()) & get(q));
            let want = (get(rst_l) & get(lit(v)))
                | (!get(rst_l)
                    & ((get(l.map.get(en).unwrap()[0]) & get(lit(d)))
                        | (!get(l.map.get(en).unwrap()[0]) & get(q))));
            assert_eq!(next, want, "bit {k} word {w}");
        }
    }
}

#[test]
fn seq_elements_are_named() {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let clk = input(&mut ir, m, "clk", 1);
    let en = input(&mut ir, m, "en", 1);
    let d = input(&mut ir, m, "d", 4);
    let d2 = input(&mut ir, m, "d2", 2);
    let d1 = input(&mut ir, m, "d1", 1);
    let r = reg(&mut ir, m, "q[7:4]", clk, d, None, None);
    let r2 = reg(&mut ir, m, "mem[3][1:0]", clk, d2, None, None);
    let r1 = reg(&mut ir, m, "flag", clk, d1, None, None);
    let lat = ir
        .add_op(
            m,
            OpSpec::Latch {
                name: "lat[0:1]",
                en,
                d: d2,
            },
            None,
            None,
        )
        .unwrap();
    let cg = ir
        .add_op(
            m,
            OpSpec::ClockGate {
                name: "gate",
                clk,
                en,
                te: d1,
            },
            None,
            None,
        )
        .unwrap();
    output(&mut ir, m, "r", r);
    output(&mut ir, m, "r2", r2);
    output(&mut ir, m, "r1", r1);
    output_of(&mut ir, m, "l", lat);
    output_of(&mut ir, m, "g", cg);
    let l = lowered(&ir);
    let name_of = |v: ValueId, k: usize| {
        let q = l.map.get(v).unwrap()[k];
        let seq = l.bit.seq_of(q.node()).unwrap();
        l.bit.str(l.bit.seq_name(seq)).to_owned()
    };
    // The name is the declared index, whatever the position in the register: bit 0 of
    // `q[7:4]` is `q[4]`.
    let names: Vec<String> = (0..4).map(|k| name_of(r, k)).collect();
    assert_eq!(names, ["q[4]", "q[5]", "q[6]", "q[7]"]);
    assert_eq!(name_of(r2, 0), "mem[3][0]");
    assert_eq!(name_of(r2, 1), "mem[3][1]");
    assert_eq!(name_of(r1, 0), "flag");
    // A descending declaration `lat[0:1]` still names bit 0 `lat[1]`.
    assert_eq!(name_of(value(&ir, lat), 0), "lat[1]");
    assert_eq!(name_of(value(&ir, cg), 0), "gate");
    // A name that does not fit the width is refused with the code of the Word IR.
    let mut bad = WordIr::new();
    let bm = bad.add_module("top").unwrap();
    let bclk = input(&mut bad, bm, "clk", 1);
    let bd = input(&mut bad, bm, "d", 4);
    let bq = reg(&mut bad, bm, "q[1:0]", bclk, bd, None, None);
    output(&mut bad, bm, "q", bq);
    let e = lower_err(&bad);
    assert_eq!(codes(&e), ["WRD0121"]);
}

#[test]
fn latch_and_clock_gate_lowered() {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let clk = input(&mut ir, m, "clk", 1);
    let en = input(&mut ir, m, "en", 1);
    let te = input(&mut ir, m, "te", 1);
    let d = input(&mut ir, m, "d", 2);
    let lat = ir
        .add_op(
            m,
            OpSpec::Latch {
                name: "l[1:0]",
                en,
                d,
            },
            None,
            None,
        )
        .unwrap();
    let cg = ir
        .add_op(
            m,
            OpSpec::ClockGate {
                name: "cg",
                clk,
                en,
                te,
            },
            None,
            None,
        )
        .unwrap();
    output_of(&mut ir, m, "l", lat);
    output_of(&mut ir, m, "g", cg);
    let l = lowered(&ir);
    for k in 0..2 {
        let info = dff_info(&l.bit, l.map.get(value(&ir, lat)).unwrap()[k]);
        assert_eq!(info.kind, NodeKind::Latch);
        assert_eq!(info.en, Some(l.map.get(en).unwrap()[0]));
        assert_eq!(info.data, l.map.get(d).unwrap()[k]);
        assert_eq!(info.clk, None);
    }
    let info = dff_info(&l.bit, l.map.get(value(&ir, cg)).unwrap()[0]);
    assert_eq!(info.kind, NodeKind::ClockGate);
    assert_eq!(info.clk, Some(l.map.get(clk).unwrap()[0]));
    assert_eq!(info.en, Some(l.map.get(en).unwrap()[0]));
    assert_eq!(info.data, l.map.get(te).unwrap()[0]);
}

#[test]
fn register_feedback_needs_no_placeholder() {
    // q <= !q.
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let clk = input(&mut ir, m, "clk", 1);
    let seed = konst(&mut ir, m, 1, 0);
    let q = reg(&mut ir, m, "q", clk, seed, None, None);
    let nq = nary(&mut ir, m, OpKind::Not, &[q]);
    let reg_op = ir.value_op(q);
    ir.set_arg(reg_op, 1, nq).unwrap();
    output(&mut ir, m, "q", q);
    let l = lowered(&ir);
    let qlit = l.map.get(q).unwrap()[0];
    assert_eq!(dff_info(&l.bit, qlit).data, qlit.not());
    // Nothing was made for the loop: the only nodes are the input and the flop.
    let top = module(&l.bit, "top");
    assert_eq!(l.bit.nodes_of(top).len(), 2);
}

// ---- hierarchy and library cells --------------------------------------------------------------

#[test]
fn instances_of_modules() {
    let mut ir = WordIr::new();
    let leaf = ir.add_module("leaf").unwrap();
    let a = input(&mut ir, leaf, "a", 2);
    let b = input(&mut ir, leaf, "b", 1);
    let x = nary(&mut ir, leaf, OpKind::Not, &[a]);
    let y = nary(&mut ir, leaf, OpKind::Xor, &[a, a]);
    output(&mut ir, leaf, "x", x);
    output(&mut ir, leaf, "y", y);
    output(&mut ir, leaf, "z", b);
    let top = ir.add_module("top").unwrap();
    let p = input(&mut ir, top, "p", 2);
    let q = input(&mut ir, top, "q", 1);
    let u = ir
        .add_op(
            top,
            OpSpec::Inst {
                callee: leaf,
                name: "u0",
                args: &[p, q],
            },
            None,
            None,
        )
        .unwrap();
    let rs: Vec<ValueId> = ir.op_results(u).map(ValueId::new).collect();
    output(&mut ir, top, "r", rs[0]);
    output(&mut ir, top, "s", rs[2]);
    let l = lowered(&ir);
    let tb = module(&l.bit, "top");
    let insts = l.bit.insts_of(tb);
    assert_eq!(insts.len(), 1);
    assert_eq!(l.bit.str(l.bit.inst_name(insts[0])), "u0");
    assert_eq!(l.bit.inst_callee(insts[0]), module(&l.bit, "leaf"));
    // The inputs are the bits of `p` then `q`; the results are split by width.
    let mut want = l.map.get(p).unwrap().to_vec();
    want.extend(l.map.get(q).unwrap());
    assert_eq!(l.bit.inst_inputs(insts[0]), want);
    assert_eq!(l.map.get(rs[0]).unwrap().len(), 2);
    assert_eq!(l.map.get(rs[2]).unwrap().len(), 1);
    assert_eq!(l.map.module(leaf), Some(module(&l.bit, "leaf")));
}

#[test]
fn cross_coupled_instances_use_placeholders() {
    // Two instances of a module whose output is a register: each reads the other's output,
    // which is no loop through logic. Neither can be lowered before the other.
    let mut ir = WordIr::new();
    let leaf = ir.add_module("leaf").unwrap();
    let clk = input(&mut ir, leaf, "clk", 1);
    let x = input(&mut ir, leaf, "x", 2);
    let r = reg(&mut ir, leaf, "r[1:0]", clk, x, None, None);
    output(&mut ir, leaf, "y", r);
    let top = ir.add_module("top").unwrap();
    let tclk = input(&mut ir, top, "clk", 1);
    let t = input(&mut ir, top, "t", 2);
    let a = ir
        .add_op(
            top,
            OpSpec::Inst {
                callee: leaf,
                name: "a",
                args: &[tclk, t],
            },
            None,
            None,
        )
        .unwrap();
    let va = value(&ir, a);
    let b = ir
        .add_op(
            top,
            OpSpec::Inst {
                callee: leaf,
                name: "b",
                args: &[tclk, va],
            },
            None,
            None,
        )
        .unwrap();
    let vb = value(&ir, b);
    ir.set_arg(a, 1, vb).unwrap();
    output(&mut ir, top, "ya", va);
    output(&mut ir, top, "yb", vb);
    let l = lowered(&ir);
    let tb = module(&l.bit, "top");
    let insts = l.bit.insts_of(tb);
    assert_eq!(insts.len(), 2);
    assert_eq!(l.bit.inst_inputs(insts[0])[1..], *l.map.get(vb).unwrap());
    assert_eq!(l.bit.inst_inputs(insts[1])[1..], *l.map.get(va).unwrap());
    // The placeholders are gone: the module has the inputs and the instance outputs only.
    assert_eq!(count(&l.bit, tb, NodeKind::And), 0);
    assert_eq!(l.bit.nodes_of(tb).len(), 3 + 4);
}

#[test]
fn library_cell_instance_is_fixed_cell() {
    let libs = sky130();
    let mut ir = WordIr::new();
    let cell = ir.add_library_module(DLCLKP).unwrap();
    let c_clk = input(&mut ir, cell, "CLK", 1);
    let c_gate = input(&mut ir, cell, "GATE", 1);
    ir.add_op(
        cell,
        OpSpec::LibraryOutput {
            name: "GCLK",
            width: 1,
            deps: &[c_clk, c_gate],
        },
        None,
        None,
    )
    .unwrap();
    let top = ir.add_module("gated").unwrap();
    let clk = input(&mut ir, top, "clk", 1);
    let en = input(&mut ir, top, "en", 1);
    let d = input(&mut ir, top, "d", 1);
    let u = ir
        .add_op(
            top,
            OpSpec::Inst {
                callee: cell,
                name: "icg",
                args: &[clk, en],
            },
            None,
            None,
        )
        .unwrap();
    let gclk = value(&ir, u);
    let q = reg(&mut ir, top, "q", gclk, d, None, None);
    output(&mut ir, top, "q", q);
    output(&mut ir, top, "gclk", gclk);
    let l = lowered(&ir);
    // The library module has no Bit IR module.
    assert_eq!(l.bit.modules().len(), 1);
    assert_eq!(l.map.module(cell), None);
    let tb = module(&l.bit, "gated");
    let cells = l.bit.cells_of(tb);
    assert_eq!(cells.len(), 1);
    let c = cells[0];
    assert_eq!(l.bit.cell_kind(c), sc_bit::CellKind::Fixed);
    assert_eq!(l.bit.cell_libcell(c), libs.cell(DLCLKP).unwrap());
    assert_eq!(l.bit.str(l.bit.cell_name(c)), "icg");
    // The pins are the indexes in the master, whatever the order of the ports.
    let master = libs.master(libs.cell(DLCLKP).unwrap());
    let pin =
        |n: &str| u16::try_from(master.pins.iter().position(|p| p.name == n).unwrap()).unwrap();
    let (ins, outs) = l.bit.cell_master_pins(c);
    assert_eq!(ins, [pin("CLK"), pin("GATE")]);
    assert_eq!(outs, [pin("GCLK")]);
    assert_eq!(
        l.bit.cell_inputs(c),
        [l.map.get(clk).unwrap()[0], l.map.get(en).unwrap()[0]]
    );
    // The output of the cell clocks the register.
    let out = l.map.get(gclk).unwrap()[0];
    assert_eq!(l.bit.node_kind(out.node()), NodeKind::CellOut);
    assert_eq!(dff_info(&l.bit, l.map.get(q).unwrap()[0]).clk, Some(out));
}

/// The half adder of sky130 with its pins renamed as two buses, in the same name order:
/// `A[0]` (was `A`), `A[1]` (`B`), `S[0]` (`COUT`) and `S[1]` (`SUM`).
fn libs_with_a_bus_cell() -> LibSet {
    let mut library = (*sky130().libs[0].library).clone();
    for m in &mut library.masters {
        if m.name != "sky130_fd_sc_hd__ha_1" {
            continue;
        }
        for p in &mut m.pins {
            let to = match p.name.as_str() {
                "A" => "A[0]",
                "B" => "A[1]",
                "COUT" => "S[0]",
                "SUM" => "S[1]",
                _ => continue,
            };
            to.clone_into(&mut p.name);
        }
    }
    let lib = LoadedLib {
        path: "sky130-bus".to_owned(),
        digest: [0; 32],
        library: Arc::new(library),
    };
    LibSet::from_libraries("tt", vec![lib]).unwrap()
}

#[test]
fn a_bus_port_of_a_library_cell_binds_its_bit_pins() {
    let libs = libs_with_a_bus_cell();
    let mut ir = WordIr::new();
    let cell = ir.add_library_module("sky130_fd_sc_hd__ha_1").unwrap();
    let a = input(&mut ir, cell, "A", 2);
    ir.add_op(
        cell,
        OpSpec::LibraryOutput {
            name: "S",
            width: 2,
            deps: &[a],
        },
        None,
        None,
    )
    .unwrap();
    let top = ir.add_module("top").unwrap();
    let x = input(&mut ir, top, "x", 2);
    let u = ir
        .add_op(
            top,
            OpSpec::Inst {
                callee: cell,
                name: "u",
                args: &[x],
            },
            None,
            None,
        )
        .unwrap();
    output_of(&mut ir, top, "y", u);
    let ml = MatchLib::new(&libs, &DontUse::none()).unwrap();
    let l = lower(&ir, &libs, &ml, &every_control()).unwrap_or_else(|d| panic!("{d:#?}"));
    let tb = module(&l.bit, "top");
    let cells = l.bit.cells_of(tb);
    assert_eq!(cells.len(), 1);
    let c = cells[0];
    let master = libs.master(libs.cell("sky130_fd_sc_hd__ha_1").unwrap());
    let pin =
        |n: &str| u16::try_from(master.pins.iter().position(|p| p.name == n).unwrap()).unwrap();
    // Bit k of a port is the pin `p[k]`.
    let (ins, outs) = l.bit.cell_master_pins(c);
    assert_eq!(ins, [pin("A[0]"), pin("A[1]")]);
    assert_eq!(outs, [pin("S[0]"), pin("S[1]")]);
    let xs = l.map.get(x).unwrap();
    assert_eq!(l.bit.cell_inputs(c), [xs[0], xs[1]]);
    let ys = l.map.get(value(&ir, u)).unwrap();
    assert_eq!(ys.len(), 2);
    assert_ne!(ys[0], ys[1]);
}

/// A module where the output of the fixed cell `cell` (input pin `input`, output pin
/// `output`) feeds its own input through an AND with a module input.
fn cell_loop(cell: &str, input: &str, clock: Option<&str>, output: &str) -> BitIr {
    cell_loop_in(sky130(), cell, input, clock, output).0
}

/// The one BIT0103 of a loop check, with its message naming a node of the loop.
fn assert_loop_reported(r: &sc_bit::Report, nodes: &[sc_bit::NodeId]) {
    let got: Vec<(&str, &str)> = r
        .diags
        .iter()
        .map(|d| (d.code().as_str(), d.message.as_str()))
        .collect();
    let named = nodes
        .iter()
        .map(|n| format!("{n}: it is on a loop through logic"))
        .collect::<Vec<_>>();
    assert!(
        got.len() == 1
            && got[0].0 == "BIT0103"
            && named.iter().any(|m| got[0].1.starts_with(m.as_str())),
        "{got:?}, expected one of {named:?}"
    );
}

/// [`cell_loop`] on the cells of `libs`, with the nodes of the loop (the AND and the cell
/// output).
fn cell_loop_in(
    libs: &LibSet,
    cell: &str,
    input: &str,
    clock: Option<&str>,
    output: &str,
) -> (BitIr, Vec<sc_bit::NodeId>) {
    let id = libs.cell(cell).unwrap();
    let master = libs.master(id);
    let pin =
        |n: &str| u16::try_from(master.pins.iter().position(|p| p.name == n).unwrap()).unwrap();
    let mut bit = BitIr::new();
    let m = bit.add_module("top");
    let a = bit.add_input(m, "a", 0).unwrap();
    let clk = bit.add_input(m, "clk", 0).unwrap();
    let hold = bit.and(m, Lit::TRUE, Lit::TRUE, None).unwrap();
    let d = bit.and(m, a, hold, None).unwrap();
    let mut inputs = vec![(pin(input), d)];
    if let Some(c) = clock {
        inputs.push((pin(c), clk));
    }
    inputs.sort_by_key(|p| p.0);
    let (_, outs) = bit
        .fixed_cell(m, id, "u", &inputs, &[pin(output)], None)
        .unwrap();
    bit.resolve_placeholders(&[(hold.node(), outs[0])]).unwrap();
    bit.add_output(m, "y", 0, outs[0]).unwrap();
    (bit, vec![d.node(), outs[0].node()])
}

#[test]
fn a_fixed_cell_reads_the_inputs_of_its_combinational_arcs_with_the_library() {
    let regions = DpRegionTable::default();
    let codes = |r: &sc_bit::Report| {
        r.diags
            .iter()
            .map(|d| d.code().as_str().to_owned())
            .collect::<Vec<_>>()
    };
    // A flop as a fixed cell: `D` goes to the storage and `CLK` to `Q` is a clocked arc, so its
    // output reads no input. Without the library every input counts.
    let flop = cell_loop("sky130_fd_sc_hd__dfxtp_1", "D", Some("CLK"), "Q");
    assert_eq!(codes(&sc_bit::verify(&flop, &regions)), ["BIT0103"]);
    assert!(sc_bit::verify_with(&flop, &regions, Some(sky130())).is_ok());
    // A buffer: `A` to `X` is a combinational arc, so the loop stays.
    let buf = cell_loop("sky130_fd_sc_hd__buf_1", "A", None, "X");
    assert_eq!(
        codes(&sc_bit::verify_with(&buf, &regions, Some(sky130()))),
        ["BIT0103"]
    );
}

/// sky130 with the timing arcs of `cell` removed (it has a combinational arc); its function
/// stays.
fn libs_without_arcs_of(cell: &str) -> LibSet {
    let m = sky130().master(sky130().cell(cell).unwrap());
    assert!(m.arcs.iter().any(|a| a.kind == ArcKind::Combinational));
    libs_without_arcs_of_any(cell)
}

/// sky130 with every timing arc of `cell` removed; its functions stay.
fn libs_without_arcs_of_any(cell: &str) -> LibSet {
    let mut library = (*sky130().libs[0].library).clone();
    for m in &mut library.masters {
        if m.name == cell {
            m.arcs.clear();
        }
    }
    let lib = LoadedLib {
        path: "sky130-no-arcs".to_owned(),
        digest: [0; 32],
        library: Arc::new(library),
    };
    LibSet::from_libraries("tt", vec![lib]).unwrap()
}

#[test]
fn a_loop_through_a_fixed_cell_with_a_function_is_a_loop_without_arcs() {
    let regions = DpRegionTable::default();
    // The function of `X` reads `A`: the loop is real whatever the arcs say.
    let libs = libs_without_arcs_of("sky130_fd_sc_hd__buf_1");
    let (buf, nodes) = cell_loop_in(&libs, "sky130_fd_sc_hd__buf_1", "A", None, "X");
    assert_loop_reported(&sc_bit::verify_with(&buf, &regions, Some(&libs)), &nodes);
}

#[test]
fn a_latch_output_reads_its_data_and_enable_through_the_state_without_arcs() {
    // `Q` of the latch has the function `IQ`, a state variable: while the latch is open the
    // state is `D`, so a loop from `Q` back to `D` or to the enable is real, and must be found
    // with no combinational arc in the library.
    let regions = DpRegionTable::default();
    let cell = "sky130_fd_sc_hd__dlxtp_1";
    let libs = libs_without_arcs_of(cell);
    let m = libs.master(libs.cell(cell).unwrap());
    assert_eq!(m.arcs.len(), 0);
    for (input, other) in [("D", "GATE"), ("GATE", "D")] {
        let (latch, nodes) = cell_loop_in(&libs, cell, input, Some(other), "Q");
        assert_loop_reported(&sc_bit::verify_with(&latch, &regions, Some(&libs)), &nodes);
    }
}

#[test]
fn an_asynchronous_reset_reaches_the_output_of_a_flop() {
    // A clear acts without a clock (the equivalence model makes it a combinational merge on
    // `Q`), so `Q` back to `RESET_B` is a loop; `Q` back to `D` is not.
    let regions = DpRegionTable::default();
    let cell = "sky130_fd_sc_hd__dfrtp_1";
    let (to_reset, nodes) = cell_loop_in(sky130(), cell, "RESET_B", Some("CLK"), "Q");
    assert_loop_reported(
        &sc_bit::verify_with(&to_reset, &regions, Some(sky130())),
        &nodes,
    );
    // Without arcs too: the clear function of the cell names the pin.
    let libs = libs_without_arcs_of_any(cell);
    let (to_reset, nodes) = cell_loop_in(&libs, cell, "RESET_B", Some("CLK"), "Q");
    assert_loop_reported(
        &sc_bit::verify_with(&to_reset, &regions, Some(&libs)),
        &nodes,
    );
    let (to_d, _) = cell_loop_in(sky130(), cell, "D", Some("CLK"), "Q");
    assert!(sc_bit::verify_with(&to_d, &regions, Some(sky130())).is_ok());
}

#[test]
fn a_combinational_arc_from_a_storage_input_is_a_loop() {
    // A latch reads `D` into its storage and passes it to `Q` while the gate is open (a
    // combinational arc from `D`), as a memory that reads asynchronously does: `Q` back to `D`
    // is a loop.
    let regions = DpRegionTable::default();
    let libs = sky130();
    let cell = "sky130_fd_sc_hd__dlxtp_1";
    let m = libs.master(libs.cell(cell).unwrap());
    let pin = |n: &str| u16::try_from(m.pins.iter().position(|p| p.name == n).unwrap()).unwrap();
    assert!(
        m.arcs
            .iter()
            .any(|a| a.kind == ArcKind::Combinational && a.from == pin("D") && a.to == pin("Q"))
    );
    let (latch, nodes) = cell_loop_in(libs, cell, "D", Some("GATE"), "Q");
    assert_loop_reported(&sc_bit::verify_with(&latch, &regions, Some(libs)), &nodes);
}

#[test]
fn library_module_that_does_not_match_is_syn0108() {
    let build_with = |cell_name: &str, port: &str, width: u32| {
        let mut ir = WordIr::new();
        let cell = ir.add_library_module(cell_name).unwrap();
        let c_clk = input(&mut ir, cell, port, width);
        ir.add_op(
            cell,
            OpSpec::LibraryOutput {
                name: "GCLK",
                width: 1,
                deps: &[c_clk],
            },
            None,
            None,
        )
        .unwrap();
        let top = ir.add_module("top").unwrap();
        let clk = input(&mut ir, top, "clk", width);
        let u = ir
            .add_op(
                top,
                OpSpec::Inst {
                    callee: cell,
                    name: "icg",
                    args: &[clk],
                },
                None,
                None,
            )
            .unwrap();
        output_of(&mut ir, top, "y", u);
        ir
    };
    // One code for each condition: no pin, no cell. A port of two bits is the pins `CLK[0]`
    // and `CLK[1]`, which the cell lacks.
    let e = lower_err(&build_with(DLCLKP, "BOGUS", 1));
    assert_eq!(codes(&e), ["SYN0111"]);
    assert!(
        e[0].message.contains("icg")
            && e[0].message.contains("\"BOGUS\"")
            && e[0].message.contains(DLCLKP),
        "{}",
        e[0].message
    );
    let e = lower_err(&build_with("no_such_cell", "CLK", 1));
    assert_eq!(codes(&e), ["SYN0108"]);
    assert!(
        e[0].message.contains("no such cell") && e[0].message.contains("no_such_cell"),
        "{}",
        e[0].message
    );
    let e = lower_err(&build_with(DLCLKP, "CLK", 2));
    assert_eq!(codes(&e), ["SYN0111"]);
    assert!(e[0].message.contains("\"CLK[0]\""), "{}", e[0].message);
}

// ---- tri-state --------------------------------------------------------------------------------

fn tristate(ir: &mut WordIr, m: WModuleId, en: ValueId, data: ValueId) -> ValueId {
    let op = ir
        .add_op(m, OpSpec::Tristate { en, data }, None, None)
        .unwrap();
    value(ir, op)
}

#[test]
fn tristate_port_binds_cell() {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let en = input(&mut ir, m, "en", 1);
    let a = input(&mut ir, m, "a", 2);
    let b = input(&mut ir, m, "b", 2);
    let t = tristate(&mut ir, m, en, a);
    // The upper half of `z` is tri-state, the lower half is an ordinary output.
    let z = nary(&mut ir, m, OpKind::Concat, &[t, b]);
    output(&mut ir, m, "y", t);
    output(&mut ir, m, "z", z);
    let l = lowered(&ir);
    let top = module(&l.bit, "top");
    let cell = match_lib().tristates()[0].cell;
    let tris = l.bit.tris_of(top);
    assert_eq!(tris.len(), 4);
    for (i, tri) in tris.iter().enumerate() {
        assert_eq!(l.bit.tri_cell(*tri), cell);
        assert_eq!(l.bit.tri_en(*tri), l.map.get(en).unwrap()[0]);
        assert_eq!(l.bit.tri_data(*tri), l.map.get(a).unwrap()[i % 2]);
    }
    // `y` has two tri-state bits; `z` has two plain bits (`b`) and two tri-state bits.
    let dirs: Vec<_> = l
        .bit
        .ports_of(top)
        .into_iter()
        .map(|p| l.bit.port_info(p))
        .filter(|i| l.bit.str(i.name) == "z")
        .map(|i| i.dir)
        .collect();
    assert_eq!(
        dirs,
        [
            sc_bit::BitPortDir::Out,
            sc_bit::BitPortDir::Out,
            sc_bit::BitPortDir::TriOut,
            sc_bit::BitPortDir::TriOut
        ]
    );
    assert_eq!(driver(&l.bit, top, "z", 1), l.map.get(b).unwrap()[1]);
    // The cell is the smallest usable one with a three-state output.
    let areas: Vec<f64> = match_lib().tristates().iter().map(|c| c.area).collect();
    assert!(areas.windows(2).all(|w| w[0] <= w[1]));
}

#[test]
fn no_usable_tristate_cell_is_syn0103() {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let en = input(&mut ir, m, "en", 1);
    let a = input(&mut ir, m, "a", 2);
    let t = tristate(&mut ir, m, en, a);
    output(&mut ir, m, "y", t);
    let d = DontUse::new(&["*ebuf*".to_owned(), "*einv*".to_owned()]).unwrap();
    let lib = MatchLib::new(sky130(), &d).unwrap();
    assert!(lib.tristates().is_empty(), "{:?}", lib.tristates());
    let e = lower(&ir, sky130(), &lib, &every_control()).unwrap_err();
    assert_eq!(codes(&e), ["SYN0103"]);
    assert!(
        e[0].message.contains("module top") && e[0].message.contains("\"y\""),
        "{}",
        e[0].message
    );
    assert_eq!(e[0].severity(), Severity::Error);
}

#[test]
fn internal_tristate_is_syn0105() {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let en = input(&mut ir, m, "en", 1);
    let a = input(&mut ir, m, "a", 2);
    let b = input(&mut ir, m, "b", 2);
    let t = tristate(&mut ir, m, en, a);
    // Feeds logic.
    let x = nary(&mut ir, m, OpKind::And, &[t, b]);
    output(&mut ir, m, "x", x);
    // Drives nothing.
    tristate(&mut ir, m, en, b);
    let e = lower_err(&ir);
    assert_eq!(codes(&e), ["SYN0105", "SYN0105"]);
    assert!(e[0].message.contains("feeds word.and"), "{}", e[0].message);
    assert!(
        e[1].message.contains("does not drive an output port"),
        "{}",
        e[1].message
    );
}

#[test]
fn instance_of_a_module_with_a_tristate_port_is_syn0106() {
    let mut ir = WordIr::new();
    let leaf = ir.add_module("leaf").unwrap();
    let en = input(&mut ir, leaf, "en", 1);
    let a = input(&mut ir, leaf, "a", 1);
    let t = tristate(&mut ir, leaf, en, a);
    output(&mut ir, leaf, "y", t);
    let top = ir.add_module("top").unwrap();
    let e1 = input(&mut ir, top, "e", 1);
    let a1 = input(&mut ir, top, "a", 1);
    let u = ir
        .add_op(
            top,
            OpSpec::Inst {
                callee: leaf,
                name: "u",
                args: &[e1, a1],
            },
            None,
            None,
        )
        .unwrap();
    output_of(&mut ir, top, "y", u);
    let e = lower_err(&ir);
    assert_eq!(codes(&e), ["SYN0106"]);
    assert!(
        e[0].message.contains("module top")
            && e[0].message.contains("\"u\"")
            && e[0].message.contains("\"leaf\""),
        "{}",
        e[0].message
    );
}

// ---- regions, codes, determinism --------------------------------------------------------------

#[test]
fn region_tags_carried() {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let clk = input(&mut ir, m, "clk", 1);
    let s = input(&mut ir, m, "s", 1);
    let a = input(&mut ir, m, "a", 3);
    let b = input(&mut ir, m, "b", 3);
    let r = |i: u32| Some(DpRegionId::new(i));
    let and = ir
        .add_op(
            m,
            OpSpec::Nary {
                kind: OpKind::And,
                args: &[a, b],
            },
            r(1),
            None,
        )
        .unwrap();
    let mx = ir
        .add_op(
            m,
            OpSpec::Mux {
                sel: s,
                t: a,
                f: value(&ir, and),
            },
            r(2),
            None,
        )
        .unwrap();
    let rg = ir
        .add_op(
            m,
            OpSpec::Reg {
                name: "q[2:0]",
                clk,
                d: value(&ir, mx),
                en: Some(s),
                reset: None,
            },
            r(3),
            None,
        )
        .unwrap();
    let plain = nary(&mut ir, m, OpKind::Xor, &[a, b]);
    output_of(&mut ir, m, "q", rg);
    output(&mut ir, m, "p", plain);
    let table = regions(4);
    let l = lowered(&ir);
    let report = sc_bit::verify(&l.bit, &table);
    assert!(report.diags.is_empty(), "{:?}", report.diags);
    let top = module(&l.bit, "top");
    let mut seen: BTreeSet<(u8, Option<u32>)> = BTreeSet::new();
    for n in l.bit.nodes_of(top) {
        seen.insert((
            l.bit.node_kind(n).code(),
            l.bit.node_dp_region(n).map(DpRegionId::raw),
        ));
    }
    // The AND nodes of the `and` op are tagged 1 and those of the `mux` 2; the flops 3; the
    // XOR nodes of the untagged op and the inputs carry no tag.
    assert!(seen.contains(&(NodeKind::And.code(), Some(1))));
    assert!(seen.contains(&(NodeKind::And.code(), Some(2))));
    assert!(seen.contains(&(NodeKind::Dff.code(), Some(3))));
    assert!(seen.contains(&(NodeKind::Xor.code(), None)));
    assert!(seen.contains(&(NodeKind::Input.code(), None)));
    // Every gate has the tag of the op it came from: no AND node is untagged or tagged 3.
    assert!(!seen.contains(&(NodeKind::And.code(), None)));
    assert!(!seen.contains(&(NodeKind::And.code(), Some(3))));
    // Each region tags its own number of gates: 3 for the `and`, 9 for the `mux`.
    let tagged = |r: u32| {
        l.bit
            .nodes_of(top)
            .into_iter()
            .filter(|n| l.bit.node_dp_region(*n).map(DpRegionId::raw) == Some(r))
            .count()
    };
    assert_eq!((tagged(1), tagged(2), tagged(3)), (3, 9, 3));
}

#[test]
fn comb_cycle_is_syn0107() {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let a = input(&mut ir, m, "a", 1);
    let x = nary(&mut ir, m, OpKind::Not, &[a]);
    let y = nary(&mut ir, m, OpKind::Not, &[x]);
    // x = !y: a loop through logic, which the verifier refuses.
    ir.set_arg(ir.value_op(x), 0, y).unwrap();
    output(&mut ir, m, "y", y);
    let e = lower_err(&ir);
    assert_eq!(codes(&e), ["SYN0107"]);
    assert!(e[0].message.contains("module top"), "{}", e[0].message);
}

fn design() -> WordIr {
    let mut ir = WordIr::new();
    let leaf = ir.add_module("leaf").unwrap();
    let clk = input(&mut ir, leaf, "clk", 1);
    let x = input(&mut ir, leaf, "x", 8);
    let s = input(&mut ir, leaf, "s", 2);
    let c = konst(&mut ir, leaf, 8, 0x5a);
    let n = nary(&mut ir, leaf, OpKind::Xor, &[x, c, x]);
    let low = slice(&mut ir, leaf, s, 0, 1);
    let m = mux(&mut ir, leaf, low, n, c);
    let r = reg(&mut ir, leaf, "r[7:0]", clk, m, None, None);
    let red = nary(&mut ir, leaf, OpKind::OrR, &[r]);
    output(&mut ir, leaf, "y", r);
    output(&mut ir, leaf, "any", red);
    let top = ir.add_module("top").unwrap();
    let tclk = input(&mut ir, top, "clk", 1);
    let tx = input(&mut ir, top, "x", 8);
    let ts = input(&mut ir, top, "s", 2);
    let mut last = tx;
    for i in 0..6 {
        let name = format!("u{i}");
        let u = ir
            .add_op(
                top,
                OpSpec::Inst {
                    callee: leaf,
                    name: &name,
                    args: &[tclk, last, ts],
                },
                None,
                None,
            )
            .unwrap();
        last = ValueId::new(ir.op_results(u).start);
    }
    output(&mut ir, top, "y", last);
    ir
}

/// A lowering result that compares by content.
struct Same(Lowered);

impl PartialEq for Same {
    fn eq(&self, other: &Same) -> bool {
        self.0.bit.content_eq(&other.0.bit)
            && self.0.map == other.0.map
            && texts(&self.0.diags) == texts(&other.0.diags)
    }
}

impl std::fmt::Debug for Same {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{} nodes, {} notes",
            self.0.bit.node_count(),
            self.0.diags.len()
        )
    }
}

#[test]
fn lower_is_deterministic() {
    let ir = design();
    let once = lowered(&ir);
    let run = |ir: &WordIr| {
        let l = lower(ir, sky130(), match_lib(), &every_control()).unwrap();
        let found = self_check(ir, &l, 8, 7).unwrap();
        assert!(found.is_empty(), "{found:?}");
        l
    };
    // At 1, 2 and 8 threads, and twice at 8: the same Bit IR, map and notes.
    let single = determinism_check(|| Same(run(&ir))).0;
    assert!(single.bit.content_eq(&once.bit));
    assert_eq!(single.map, once.map);
    // A module is lowered after the modules it instantiates.
    let names: Vec<&str> = single
        .bit
        .modules()
        .into_iter()
        .map(|m| single.bit.module_name(m))
        .collect();
    assert_eq!(names, ["leaf", "top"]);
}

// ---- state that reads its own output ----------------------------------------------------------

#[test]
fn register_enabled_by_its_own_complement() {
    // q <= !q while !q: the enable and the data are the complement of the output.
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let clk = input(&mut ir, m, "clk", 1);
    let zero = konst(&mut ir, m, 1, 0);
    let e = input(&mut ir, m, "e", 1);
    let q = reg(&mut ir, m, "q", clk, zero, Some(e), None);
    let nq = nary(&mut ir, m, OpKind::Not, &[q]);
    let op = ir.value_op(q);
    ir.set_arg(op, 1, nq).unwrap();
    ir.set_arg(op, 2, nq).unwrap();
    output(&mut ir, m, "q", q);
    let l = lowered(&ir);
    let qlit = l.map.get(q).unwrap()[0];
    let info = dff_info(&l.bit, qlit);
    assert_eq!(info.en, Some(qlit.not()));
    assert_eq!(info.data, qlit.not());
    // No placeholder is left.
    let top = module(&l.bit, "top");
    assert_eq!(l.bit.nodes_of(top).len(), 3);
}

#[test]
fn clock_gate_enabled_by_its_own_output() {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let clk = input(&mut ir, m, "clk", 1);
    let en = input(&mut ir, m, "en", 1);
    let te = input(&mut ir, m, "te", 1);
    let cg = ir
        .add_op(
            m,
            OpSpec::ClockGate {
                name: "cg",
                clk,
                en,
                te,
            },
            None,
            None,
        )
        .unwrap();
    let g = value(&ir, cg);
    ir.set_arg(cg, 1, g).unwrap();
    output(&mut ir, m, "g", g);
    let l = lowered(&ir);
    let glit = l.map.get(g).unwrap()[0];
    assert_eq!(dff_info(&l.bit, glit).en, Some(glit));
}

#[test]
fn instance_that_reads_its_own_output() {
    let mut ir = WordIr::new();
    let leaf = ir.add_module("leaf").unwrap();
    let clk = input(&mut ir, leaf, "clk", 1);
    let x = input(&mut ir, leaf, "x", 1);
    let r = reg(&mut ir, leaf, "r", clk, x, None, None);
    output(&mut ir, leaf, "y", r);
    let top = ir.add_module("top").unwrap();
    let tclk = input(&mut ir, top, "clk", 1);
    let t = input(&mut ir, top, "t", 1);
    let u = ir
        .add_op(
            top,
            OpSpec::Inst {
                callee: leaf,
                name: "u",
                args: &[tclk, t],
            },
            None,
            None,
        )
        .unwrap();
    let y = value(&ir, u);
    ir.set_arg(u, 1, y).unwrap();
    output(&mut ir, top, "y", y);
    let l = lowered(&ir);
    let tb = module(&l.bit, "top");
    let inst = l.bit.insts_of(tb)[0];
    assert_eq!(l.bit.inst_inputs(inst)[1], l.map.get(y).unwrap()[0]);
}

// ---- the self-check compares the outputs of the cut -------------------------------------------

#[test]
fn self_check_finds_a_wrong_port_bit_order() {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let a = input(&mut ir, m, "a", 2);
    output(&mut ir, m, "y", a);
    let mut l = lowered(&ir);
    // Bit 0 of the port reads bit 1 of `a`. No Word IR value changes: only the port is wrong.
    let a0 = l.map.get(a).unwrap()[0];
    let a1 = l.map.get(a).unwrap()[1];
    l.bit.replace_uses(a0, a1).unwrap();
    let found = self_check(&ir, &l, 4, 7).unwrap();
    assert_eq!(codes(&found), ["CHK0001"]);
    assert!(
        found[0].message.contains("synth.lower") && found[0].message.contains("output port y[0]"),
        "{}",
        found[0].message
    );
}

/// A register `q` with an asynchronous reset `rst = a & b` to 0, and an enable `e`.
fn reset_design() -> (WordIr, ValueId, [ValueId; 3]) {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let clk = input(&mut ir, m, "clk", 1);
    let a = input(&mut ir, m, "a", 1);
    let b = input(&mut ir, m, "b", 1);
    let e = input(&mut ir, m, "e", 1);
    let f = input(&mut ir, m, "f", 1);
    let d = input(&mut ir, m, "d", 1);
    let rst = nary(&mut ir, m, OpKind::And, &[a, b]);
    let zero = konst(&mut ir, m, 1, 0);
    let q = reg(
        &mut ir,
        m,
        "q",
        clk,
        d,
        Some(e),
        Some(Reset {
            kind: ResetKind::Async,
            signal: rst,
            value: zero,
        }),
    );
    output(&mut ir, m, "q", q);
    (ir, q, [rst, e, f])
}

#[test]
fn self_check_finds_a_swapped_reset_polarity() {
    let (ir, q, [rst, _, _]) = reset_design();
    let mut l = lowered(&ir);
    let top = module(&l.bit, "top");
    // Every use of the reset reads its complement now.
    let g = l.map.get(rst).unwrap()[0];
    let flipped = l.bit.xor(top, g, Lit::TRUE, None).unwrap();
    l.bit.replace_uses(g, flipped).unwrap();
    let info = dff_info(&l.bit, l.map.get(q).unwrap()[0]);
    assert_eq!(info.async_ctrl.map(|c| c.0), Some(flipped));
    let found = self_check(&ir, &l, 4, 7).unwrap();
    assert_eq!(codes(&found), ["CHK0001"]);
    assert!(
        found[0].message.contains("next state of q bit 0"),
        "{}",
        found[0].message
    );
}

#[test]
fn self_check_finds_a_wrong_enable() {
    let (ir, q, [_, e, f]) = reset_design();
    let mut l = lowered(&ir);
    let (e_lit, f_lit) = (l.map.get(e).unwrap()[0], l.map.get(f).unwrap()[0]);
    l.bit.replace_uses(e_lit, f_lit).unwrap();
    let info = dff_info(&l.bit, l.map.get(q).unwrap()[0]);
    assert_eq!(info.en, Some(f_lit));
    let found = self_check(&ir, &l, 4, 7).unwrap();
    assert_eq!(codes(&found), ["CHK0001"]);
    assert!(
        found[0].message.contains("next state of q bit 0"),
        "{}",
        found[0].message
    );
}

#[test]
fn wide_one_hot_select_is_exercised() {
    // A 16-way select that is a free input: random patterns are one-hot once in 4096.
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let sel = input(&mut ir, m, "sel", 16);
    let d: Vec<ValueId> = (0..16)
        .map(|i| input(&mut ir, m, &format!("d{i}"), 1))
        .collect();
    let op = ir
        .add_op(m, OpSpec::OnehotMux { sel, data: &d }, None, None)
        .unwrap();
    output_of(&mut ir, m, "y", op);
    let mut l = lowered(&ir);
    // One data bit is read in place of another: only a one-hot select shows it.
    let (d3, d4) = (l.map.get(d[3]).unwrap()[0], l.map.get(d[4]).unwrap()[0]);
    l.bit.replace_uses(d3, d4).unwrap();
    let found = self_check(&ir, &l, 1, 7).unwrap();
    // The value and the port both differ.
    assert_eq!(codes(&found), ["CHK0001", "CHK0001"]);
    assert!(
        found.iter().any(|d| d.message.contains("output port y[0]")),
        "{found:?}"
    );
}

/// Checks that `self_check` reports exactly one `CHK0001` whose message holds `detail`.
fn assert_caught(ir: &WordIr, l: &Lowered, detail: &str) {
    let found = self_check(ir, l, 4, 7).unwrap();
    assert_eq!(codes(&found), ["CHK0001"], "{detail}: {found:?}");
    assert!(
        found[0].message.contains("synth.lower") && found[0].message.contains(detail),
        "{detail}: {}",
        found[0].message
    );
}

#[test]
fn self_check_finds_a_wrong_latch_next_state() {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let en = input(&mut ir, m, "en", 1);
    let d = input(&mut ir, m, "d", 1);
    let other = input(&mut ir, m, "o", 1);
    let lat = ir
        .add_op(m, OpSpec::Latch { name: "l", en, d }, None, None)
        .unwrap();
    output_of(&mut ir, m, "l", lat);
    let mut l = lowered(&ir);
    let (d_lit, o_lit) = (l.map.get(d).unwrap()[0], l.map.get(other).unwrap()[0]);
    l.bit.replace_uses(d_lit, o_lit).unwrap();
    assert_caught(&ir, &l, "next state of l bit 0");
}

#[test]
fn self_check_finds_wrong_clock_gate_pins() {
    for (pin, detail) in [
        (0, "clock of cg"),
        (1, "enable of cg"),
        (2, "test enable of cg"),
    ] {
        let mut ir = WordIr::new();
        let m = ir.add_module("top").unwrap();
        let clk = input(&mut ir, m, "clk", 1);
        let en = input(&mut ir, m, "en", 1);
        let te = input(&mut ir, m, "te", 1);
        let other = input(&mut ir, m, "o", 1);
        let cg = ir
            .add_op(
                m,
                OpSpec::ClockGate {
                    name: "cg",
                    clk,
                    en,
                    te,
                },
                None,
                None,
            )
            .unwrap();
        output_of(&mut ir, m, "g", cg);
        let mut l = lowered(&ir);
        let old = l.map.get([clk, en, te][pin]).unwrap()[0];
        l.bit
            .replace_uses(old, l.map.get(other).unwrap()[0])
            .unwrap();
        assert_caught(&ir, &l, detail);
    }
}

#[test]
fn self_check_finds_a_wrong_flop_clock() {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let clk = input(&mut ir, m, "clk", 1);
    let other = input(&mut ir, m, "o", 1);
    let d = input(&mut ir, m, "d", 1);
    let q = reg(&mut ir, m, "q", clk, d, None, None);
    output(&mut ir, m, "q", q);
    let mut l = lowered(&ir);
    let (c, o) = (l.map.get(clk).unwrap()[0], l.map.get(other).unwrap()[0]);
    l.bit.replace_uses(c, o).unwrap();
    assert_caught(&ir, &l, "clock of q");
}

#[test]
fn self_check_finds_a_wrong_instance_input() {
    let mut ir = WordIr::new();
    let leaf = ir.add_module("leaf").unwrap();
    let x = input(&mut ir, leaf, "x", 1);
    output(&mut ir, leaf, "y", x);
    let top = ir.add_module("top").unwrap();
    let a = input(&mut ir, top, "a", 1);
    let other = input(&mut ir, top, "o", 1);
    let u = ir
        .add_op(
            top,
            OpSpec::Inst {
                callee: leaf,
                name: "u",
                args: &[a],
            },
            None,
            None,
        )
        .unwrap();
    output_of(&mut ir, top, "y", u);
    let mut l = lowered(&ir);
    let (a_lit, o_lit) = (l.map.get(a).unwrap()[0], l.map.get(other).unwrap()[0]);
    l.bit.replace_uses(a_lit, o_lit).unwrap();
    assert_caught(&ir, &l, "input 0 of instance (argument 0)");
}

#[test]
fn self_check_finds_a_wrong_fixed_cell_input() {
    let mut ir = WordIr::new();
    let cell = ir.add_library_module(DLCLKP).unwrap();
    let c_clk = input(&mut ir, cell, "CLK", 1);
    let c_gate = input(&mut ir, cell, "GATE", 1);
    ir.add_op(
        cell,
        OpSpec::LibraryOutput {
            name: "GCLK",
            width: 1,
            deps: &[c_clk, c_gate],
        },
        None,
        None,
    )
    .unwrap();
    let top = ir.add_module("gated").unwrap();
    let clk = input(&mut ir, top, "clk", 1);
    let en = input(&mut ir, top, "en", 1);
    let other = input(&mut ir, top, "o", 1);
    let u = ir
        .add_op(
            top,
            OpSpec::Inst {
                callee: cell,
                name: "icg",
                args: &[clk, en],
            },
            None,
            None,
        )
        .unwrap();
    output_of(&mut ir, top, "g", u);
    let mut l = lowered(&ir);
    let (e, o) = (l.map.get(en).unwrap()[0], l.map.get(other).unwrap()[0]);
    l.bit.replace_uses(e, o).unwrap();
    assert_caught(&ir, &l, "input 1 of instance (argument 1)");
}

#[test]
fn self_check_finds_wrong_tristate_pins() {
    for (corrupt_enable, detail) in [(true, "y[0] enable"), (false, "y[0] data")] {
        let mut ir = WordIr::new();
        let m = ir.add_module("top").unwrap();
        let en = input(&mut ir, m, "en", 1);
        let a = input(&mut ir, m, "a", 1);
        let other = input(&mut ir, m, "o", 1);
        let t = tristate(&mut ir, m, en, a);
        output(&mut ir, m, "y", t);
        let mut l = lowered(&ir);
        let old = l.map.get(if corrupt_enable { en } else { a }).unwrap()[0];
        l.bit
            .replace_uses(old, l.map.get(other).unwrap()[0])
            .unwrap();
        assert_caught(&ir, &l, detail);
    }
}

// ---- the self-check can fail ------------------------------------------------------------------

#[test]
fn self_check_finds_a_wrong_lowering() {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let a = input(&mut ir, m, "a", 2);
    let b = input(&mut ir, m, "b", 2);
    let x = nary(&mut ir, m, OpKind::And, &[a, b]);
    output(&mut ir, m, "x", x);
    let mut l = lowered(&ir);
    // Break the lowering: the AND of bit 0 reads the complement of `a`.
    let and = l.map.get(x).unwrap()[0].node();
    let a0 = l.map.get(a).unwrap()[0];
    l.bit.set_fanin(and, 0, a0.not()).unwrap();
    let found = self_check(&ir, &l, 4, 7).unwrap();
    // The value and the port that it drives both differ.
    assert_eq!(codes(&found), ["CHK0001", "CHK0001"]);
    assert!(
        found[0].message.contains("synth.lower")
            && found[0].message.contains("module top")
            && found[0].message.contains("word.and")
            && found[0].message.contains("bit 0"),
        "{}",
        found[0].message
    );
}

#[test]
fn self_check_compares_care_bits_only() {
    // The evaluator leaves the bits of the `dontcare` open; the Bit IR has 0 there. The XOR
    // with an input is open as well, so the check passes whatever the input is.
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let a = input(&mut ir, m, "a", 3);
    let d = ir
        .add_op(m, OpSpec::DontCare { width: 3 }, None, None)
        .unwrap();
    let x = nary_of(&mut ir, m, OpKind::Xor, a, d);
    output(&mut ir, m, "x", x);
    let l = lowered(&ir);
    let found = self_check(&ir, &l, 4, 1).unwrap();
    assert!(found.is_empty(), "{found:?}");
}

/// Many differences that show at different patterns of several words: the reports come by
/// pattern, a value before the port that it drives, and stop at 16.
#[test]
fn self_check_reports_in_pattern_order_and_stops_at_sixteen() {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let x = input(&mut ir, m, "x", 1);
    let mut firsts = Vec::new();
    for i in 0..40 {
        // `a & r0 & .. & r5 & !n`: all zeros and all ones give 0, and replacing `a` by `x`
        // differs only when the rest is 1 and `a` differs from `x`: about one pattern in 256.
        let a = input(&mut ir, m, &format!("a{i}"), 1);
        let mut args = vec![a];
        for k in 0..6 {
            args.push(input(&mut ir, m, &format!("r{i}_{k}"), 1));
        }
        let n = input(&mut ir, m, &format!("n{i}"), 1);
        args.push(nary(&mut ir, m, OpKind::Not, &[n]));
        let y = nary(&mut ir, m, OpKind::And, &args);
        output(&mut ir, m, &format!("o{i}"), y);
        firsts.push(a);
    }
    let mut l = lowered(&ir);
    for a in firsts {
        let (a_lit, x_lit) = (l.map.get(a).unwrap()[0], l.map.get(x).unwrap()[0]);
        l.bit.replace_uses(a_lit, x_lit).unwrap();
    }
    let found = self_check(&ir, &l, 16, 7).unwrap();
    assert_eq!(found.len(), 16, "{found:#?}");
    let key = |d: &Diagnostic| {
        let p = d.payload["pattern"].as_u64().unwrap();
        (p, u8::from(d.payload.get("value").is_none()))
    };
    let keys: Vec<(u64, u8)> = found.iter().map(key).collect();
    let mut sorted = keys.clone();
    sorted.sort_unstable();
    assert_eq!(keys, sorted, "reports are by pattern, values before ports");
    assert!(
        keys.iter().any(|(p, _)| *p >= 64),
        "a difference in a later word: {keys:?}"
    );
    assert!(keys.iter().any(|(_, s)| *s == 0) && keys.iter().any(|(_, s)| *s == 1));
    let whats: std::collections::BTreeSet<&str> = found
        .iter()
        .map(|d| d.payload["what"].as_str().unwrap())
        .collect();
    assert_eq!(whats.len(), 16, "each difference once: {whats:?}");
}

#[test]
fn a_ring_of_fields_through_two_instances_lowers_without_a_bit_loop() {
    // Each leaf maps field 0 of its 2-bit input to field 1 of its output: y = {x[0], 0}. The
    // parent feeds field 1 of the output of each leaf to field 1 of the input of the other, so
    // the Word IR has a cycle through the instances and no bit depends on itself. The Bit IR
    // must verify (no BIT0103) and `self_check` must agree with the evaluator.
    let mut ir = WordIr::new();
    let leaf = ir.add_module("leaf").unwrap();
    let x = input(&mut ir, leaf, "x", 2);
    let x0 = slice(&mut ir, leaf, x, 0, 1);
    let zero = konst(&mut ir, leaf, 1, 0);
    let y = nary(&mut ir, leaf, OpKind::Concat, &[x0, zero]);
    output(&mut ir, leaf, "y", y);
    let top = ir.add_module("top").unwrap();
    let a = input(&mut ir, top, "a", 1);
    let b = input(&mut ir, top, "b", 1);
    let args0 = nary(&mut ir, top, OpKind::Concat, &[a, a]);
    let args1 = nary(&mut ir, top, OpKind::Concat, &[b, b]);
    let inst = |ir: &mut WordIr, name: &str, arg: ValueId| {
        ir.add_op(
            top,
            OpSpec::Inst {
                callee: leaf,
                name,
                args: &[arg],
            },
            None,
            None,
        )
        .unwrap()
    };
    let u0 = inst(&mut ir, "u0", args0);
    let u1 = inst(&mut ir, "u1", args1);
    let (y0, y1) = (value(&ir, u0), value(&ir, u1));
    let (h0, h1) = (slice(&mut ir, top, y0, 1, 1), slice(&mut ir, top, y1, 1, 1));
    let into0 = nary(&mut ir, top, OpKind::Concat, &[h1, a]);
    let into1 = nary(&mut ir, top, OpKind::Concat, &[h0, b]);
    ir.set_arg(u0, 0, into0).unwrap();
    ir.set_arg(u1, 0, into1).unwrap();
    output(&mut ir, top, "p", y0);
    output(&mut ir, top, "q", y1);
    // `lowered` verifies the Word IR and the Bit IR (BIT0103 would be reported there) and runs
    // `self_check`.
    let l = lowered(&ir);
    assert!(l.diags.iter().all(|d| d.code().as_str() != "BIT0103"));
}

#[test]
fn a_ring_where_a_field_reads_itself_through_an_instance_is_refused_before_the_lowering() {
    // y = {x[0] ^ x[1], 0} and the parent feeds y[1] to x[1]: field 1 reads itself.
    let mut ir = WordIr::new();
    let leaf = ir.add_module("leaf").unwrap();
    let x = input(&mut ir, leaf, "x", 2);
    let (x0, x1) = (slice(&mut ir, leaf, x, 0, 1), slice(&mut ir, leaf, x, 1, 1));
    let both = nary(&mut ir, leaf, OpKind::Xor, &[x0, x1]);
    let zero = konst(&mut ir, leaf, 1, 0);
    let y = nary(&mut ir, leaf, OpKind::Concat, &[both, zero]);
    output(&mut ir, leaf, "y", y);
    let top = ir.add_module("top").unwrap();
    let a = input(&mut ir, top, "a", 1);
    let args = nary(&mut ir, top, OpKind::Concat, &[a, a]);
    let u = ir
        .add_op(
            top,
            OpSpec::Inst {
                callee: leaf,
                name: "u",
                args: &[args],
            },
            None,
            None,
        )
        .unwrap();
    let yv = value(&ir, u);
    let h = slice(&mut ir, top, yv, 1, 1);
    let into = nary(&mut ir, top, OpKind::Concat, &[h, a]);
    ir.set_arg(u, 0, into).unwrap();
    output(&mut ir, top, "p", yv);
    let report = verify(&ir, &regions(4), &VerifyOptions::structural(1000));
    let found: Vec<&str> = report.diags.iter().map(|d| d.code().as_str()).collect();
    assert_eq!(found, ["WRD0104"], "{:#?}", report.diags);
}

// ---- structural hashing -----------------------------------------------------------------------

/// The AND and XOR nodes of `top`.
fn gates(l: &Lowered) -> (usize, usize) {
    let top = module(&l.bit, "top");
    let count = |k: NodeKind| {
        l.bit
            .nodes_of(top)
            .into_iter()
            .filter(|n| l.bit.node_kind(*n) == k)
            .count()
    };
    (count(NodeKind::And), count(NodeKind::Xor))
}

#[test]
fn the_same_gate_twice_is_one_node() {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let a = input(&mut ir, m, "a", 1);
    let b = input(&mut ir, m, "b", 1);
    let x = nary(&mut ir, m, OpKind::And, &[a, b]);
    let y = nary(&mut ir, m, OpKind::And, &[a, b]);
    let p = nary(&mut ir, m, OpKind::Xor, &[a, b]);
    let q = nary(&mut ir, m, OpKind::Xor, &[a, b]);
    for (n, v) in [("x", x), ("y", y), ("p", p), ("q", q)] {
        output(&mut ir, m, n, v);
    }
    let l = lowered(&ir);
    assert_eq!(gates(&l), (1, 1));
}

#[test]
fn commuted_operands_and_complements_share_a_node() {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let a = input(&mut ir, m, "a", 1);
    let b = input(&mut ir, m, "b", 1);
    let na = nary(&mut ir, m, OpKind::Not, &[a]);
    let x = nary(&mut ir, m, OpKind::And, &[a, b]);
    let y = nary(&mut ir, m, OpKind::And, &[b, a]);
    let p = nary(&mut ir, m, OpKind::Xor, &[a, b]);
    let q = nary(&mut ir, m, OpKind::Xor, &[b, a]);
    // `!a ^ b` is the complement of `a ^ b`: the same node.
    let r = nary(&mut ir, m, OpKind::Xor, &[na, b]);
    // `a | b` is `!(!a & !b)`, another AND; `!a & b` is not `a & b`.
    let o = nary(&mut ir, m, OpKind::Or, &[a, b]);
    let z = nary(&mut ir, m, OpKind::And, &[na, b]);
    for (n, v) in [
        ("x", x),
        ("y", y),
        ("p", p),
        ("q", q),
        ("r", r),
        ("o", o),
        ("z", z),
    ] {
        output(&mut ir, m, n, v);
    }
    let l = lowered(&ir);
    // Three ANDs (`a & b`, `!a & !b`, `!a & b`) and one XOR.
    assert_eq!(gates(&l), (3, 1));
}

#[test]
fn constant_and_equal_operands_make_no_gate() {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let a = input(&mut ir, m, "a", 1);
    let zero = konst(&mut ir, m, 1, 0);
    let one = konst(&mut ir, m, 1, 1);
    let na = nary(&mut ir, m, OpKind::Not, &[a]);
    let v = [
        nary(&mut ir, m, OpKind::And, &[a, zero]),
        nary(&mut ir, m, OpKind::And, &[a, one]),
        nary(&mut ir, m, OpKind::And, &[a, a]),
        nary(&mut ir, m, OpKind::And, &[a, na]),
        nary(&mut ir, m, OpKind::Xor, &[a, a]),
        nary(&mut ir, m, OpKind::Xor, &[a, na]),
        nary(&mut ir, m, OpKind::Xor, &[a, one]),
    ];
    for (i, x) in v.iter().enumerate() {
        output(&mut ir, m, &format!("o{i}"), *x);
    }
    let l = lowered(&ir);
    assert_eq!(gates(&l), (0, 0));
}

#[test]
fn gates_of_different_regions_or_operands_stay_apart() {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let a = input(&mut ir, m, "a", 1);
    let b = input(&mut ir, m, "b", 1);
    let c = input(&mut ir, m, "c", 1);
    let r = |i: u32| Some(DpRegionId::new(i));
    let mut and_in = |region, x, y| {
        let op = ir
            .add_op(
                m,
                OpSpec::Nary {
                    kind: OpKind::And,
                    args: &[x, y],
                },
                region,
                None,
            )
            .unwrap();
        value(&ir, op)
    };
    let outs = [
        and_in(r(1), a, b),
        and_in(r(1), a, b),
        and_in(r(2), a, b),
        and_in(None, a, b),
        and_in(r(1), a, c),
    ];
    for (i, x) in outs.iter().enumerate() {
        output(&mut ir, m, &format!("o{i}"), *x);
    }
    let l = lowered(&ir);
    // `a & b` once per tag (1, 2, none) and `a & c` once.
    assert_eq!(gates(&l), (4, 0));
}

#[test]
fn a_repeated_compare_is_built_once_and_still_checks() {
    // The same 8-bit compare under three outputs, as an inlined function would repeat it:
    // three copies have the gates of one.
    let build = |copies: u32| {
        let mut ir = WordIr::new();
        let m = ir.add_module("top").unwrap();
        let a = input(&mut ir, m, "a", 8);
        let b = input(&mut ir, m, "b", 8);
        for k in 0..copies {
            let e = nary(&mut ir, m, OpKind::Xor, &[a, b]);
            let any = nary(&mut ir, m, OpKind::OrR, &[e]);
            output(&mut ir, m, &format!("o{k}"), any);
        }
        ir
    };
    let three = lowered(&build(3));
    let single = lowered(&build(1));
    assert_eq!(gates(&three), gates(&single));
}

// ---- origins ----------------------------------------------------------------------------------

#[test]
fn lowering_puts_every_row_in_the_scope_of_its_module() {
    // The Word IR has no scope below a module, so every row comes from scope 0 of its module:
    // registers, latches, clock gates, instances, library cells and plain logic alike.
    let mut ir = WordIr::new();
    let leaf = ir.add_module("leaf").unwrap();
    let a = input(&mut ir, leaf, "a", 2);
    let n = nary(&mut ir, leaf, OpKind::Not, &[a]);
    output(&mut ir, leaf, "n", n);
    let top = ir.add_module("top").unwrap();
    let clk = input(&mut ir, top, "clk", 1);
    let en = input(&mut ir, top, "en", 1);
    let d = input(&mut ir, top, "d", 2);
    let x = nary(&mut ir, top, OpKind::Xor, &[d, d]);
    let q = reg(&mut ir, top, "q[1:0]", clk, x, Some(en), None);
    let lat = ir
        .add_op(
            top,
            OpSpec::Latch {
                name: "l[1:0]",
                en,
                d,
            },
            None,
            None,
        )
        .unwrap();
    let cg = ir
        .add_op(
            top,
            OpSpec::ClockGate {
                name: "cg",
                clk,
                en,
                te: en,
            },
            None,
            None,
        )
        .unwrap();
    let u = ir
        .add_op(
            top,
            OpSpec::Inst {
                callee: leaf,
                name: "u0",
                args: &[q],
            },
            None,
            None,
        )
        .unwrap();
    output_of(&mut ir, top, "l", lat);
    output_of(&mut ir, top, "g", cg);
    output_of(&mut ir, top, "u", u);
    let l = lowered(&ir);
    let mut rows = 0;
    for m in l.bit.modules() {
        assert_eq!(l.bit.module_scopes(m), 1);
        for n in l.bit.nodes_of(m) {
            assert_eq!(l.bit.node_origin(n), 0, "{:?}", l.bit.node_kind(n));
            rows += 1;
        }
        for i in l.bit.insts_of(m) {
            assert_eq!(l.bit.inst_origin(i), 0);
        }
    }
    assert!(rows > 8);
    // A register, a latch and a clock gate are among them.
    let kinds: Vec<NodeKind> = l
        .bit
        .nodes_of(module(&l.bit, "top"))
        .into_iter()
        .map(|n| l.bit.node_kind(n))
        .collect();
    for k in [NodeKind::Dff, NodeKind::Latch, NodeKind::ClockGate] {
        assert!(kinds.contains(&k), "{k:?}");
    }
}

#[test]
fn a_port_marked_as_a_vector_of_one_bit_keeps_the_mark_in_the_bit_ir() {
    // `a` and `y` are `logic [0:0]`, `b` and `z` are scalars; `w` is two bits.
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let a = ir
        .add_op(
            m,
            OpSpec::Input {
                name: "a",
                width: 1,
            },
            None,
            None,
        )
        .unwrap();
    let b = input(&mut ir, m, "b", 1);
    let w = input(&mut ir, m, "w", 2);
    let av = value(&ir, a);
    ir.set_port_vector(a).unwrap();
    let y = ir
        .add_op(
            m,
            OpSpec::Output {
                name: "y",
                value: av,
            },
            None,
            None,
        )
        .unwrap();
    ir.set_port_vector(y).unwrap();
    output(&mut ir, m, "z", b);
    output(&mut ir, m, "v", w);
    let l = lowered(&ir);
    let bm = module(&l.bit, "top");
    let marks: Vec<(String, u32, bool)> = l
        .bit
        .ports_of(bm)
        .into_iter()
        .map(|p| {
            let i = l.bit.port_info(p);
            (l.bit.str(i.name).to_owned(), i.bit, i.vector)
        })
        .collect();
    let got: BTreeSet<(String, u32, bool)> = marks.into_iter().collect();
    let want: BTreeSet<(String, u32, bool)> = [
        ("a", 0, true),
        ("b", 0, false),
        ("w", 0, false),
        ("w", 1, false),
        ("y", 0, true),
        ("z", 0, false),
        ("v", 0, false),
        ("v", 1, false),
    ]
    .into_iter()
    .map(|(n, k, v)| (n.to_owned(), k, v))
    .collect();
    assert_eq!(got, want);
}

#[test]
fn with_gating_an_enable_that_no_flop_carries_stays_on_the_flop() {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let clk = input(&mut ir, m, "clk", 1);
    let rst = input(&mut ir, m, "rst", 1);
    let en = input(&mut ir, m, "en", 1);
    let d = input(&mut ir, m, "d", 4);
    let init = konst(&mut ir, m, 4, 0);
    let q = reg(
        &mut ir,
        m,
        "q[3:0]",
        clk,
        d,
        Some(en),
        Some(Reset {
            kind: ResetKind::Async,
            signal: rst,
            value: init,
        }),
    );
    output(&mut ir, m, "q", q);
    let gating = LowerOpts {
        carriers: Some(sc_synth::carriers_for_gating(match_lib())),
        ..LowerOpts::default()
    };
    let l = lower(&ir, sky130(), match_lib(), &gating).unwrap();
    let en_l = l.map.get(en).unwrap()[0];
    let qs = l.map.get(q).unwrap();
    assert_eq!(qs.len(), 4);
    for lit in qs {
        let info = dff_info(&l.bit, *lit);
        assert_eq!(info.en, Some(en_l));
        assert!(info.async_ctrl.is_some());
    }
    // sky130 has no flop with an enable and an asynchronous reset: the enable is folded.
    let l = lower(&ir, sky130(), match_lib(), &LowerOpts::default()).unwrap();
    for lit in l.map.get(q).unwrap() {
        assert_eq!(dff_info(&l.bit, *lit).en, None);
    }
}

#[test]
fn without_a_gate_cell_gating_keeps_the_library_carriers() {
    assert_ne!(
        sc_synth::carriers_for_gating(match_lib()),
        sc_synth::carriers(match_lib())
    );
    let d = DontUse::new(&["*lclkp_*".to_owned()]).unwrap();
    let lib = MatchLib::new(sky130(), &d).unwrap();
    assert_eq!(lib.clock_gates().len(), 0);
    assert_eq!(
        sc_synth::carriers_for_gating(&lib),
        sc_synth::carriers(&lib)
    );
}

// ---- n-ary gates by arrival ---------------------------------------------------------------------

/// The n-ary `and`, `or` and `xor` combine the two earliest literals first (Golumbic), so the
/// depth of the result is the bound of the greedy merge, and ties go by literal ID.
#[allow(
    clippy::cast_possible_truncation,
    reason = "tests; the draws and counts are small"
)]
mod arrival {
    use super::*;
    use sc_bit::name_key;
    use sc_check::{CheckOpts, check_comb, pair};
    use sc_kernel::Job;
    use sc_sat::{BatSolver, Budget};
    use std::collections::{BTreeMap, BinaryHeap};

    /// The arrival of a literal in AIG levels: an AND is one level, an XOR two (three ANDs).
    fn level(bit: &BitIr, memo: &mut BTreeMap<u32, u32>, l: Lit) -> u32 {
        let n = l.node();
        if let Some(v) = memo.get(&n.raw()) {
            return *v;
        }
        let v = match bit.node_kind(n) {
            kind @ (NodeKind::And | NodeKind::Xor) => {
                let [a, b] = bit.fanins(n);
                let d = if kind == NodeKind::Xor { 2 } else { 1 };
                d + level(bit, memo, a).max(level(bit, memo, b))
            }
            _ => 0,
        };
        memo.insert(n.raw(), v);
        v
    }

    /// The least depth of a tree of gates of delay `d` over operands that arrive at `arr`
    /// (Golumbic 1976): merge the two earliest, `max(a, b) + d`.
    fn bound(arr: &[u32], d: u32) -> u32 {
        let mut heap: BinaryHeap<std::cmp::Reverse<u32>> =
            arr.iter().map(|a| std::cmp::Reverse(*a)).collect();
        while heap.len() > 1 {
            let (a, b) = (heap.pop().unwrap().0, heap.pop().unwrap().0);
            heap.push(std::cmp::Reverse(a.max(b) + d));
        }
        heap.pop().unwrap().0
    }

    /// A one-bit value that arrives `len` AND levels late: a chain of `len` ANDs over fresh
    /// inputs.
    fn late(ir: &mut WordIr, m: WModuleId, tag: usize, len: u32) -> ValueId {
        let mut v = input(ir, m, &format!("x{tag}_0"), 1);
        for k in 1..=len {
            let f = input(ir, m, &format!("x{tag}_{k}"), 1);
            v = nary(ir, m, OpKind::And, &[v, f]);
        }
        v
    }

    fn top(bit: &BitIr) -> BModuleId {
        module(bit, "top")
    }

    fn rng(s: &mut u64) -> u64 {
        *s ^= *s << 13;
        *s ^= *s >> 7;
        *s ^= *s << 17;
        *s
    }

    /// The depth of `kind` over operands that arrive at random times is the Golumbic bound of
    /// their arrivals. The count-balanced tree misses it on most draws.
    #[test]
    fn the_depth_is_the_golumbic_bound_on_random_arrivals() {
        let mut s = 0x2545_f491_4f6c_dd1du64;
        for (kind, d) in [(OpKind::And, 1), (OpKind::Or, 1), (OpKind::Xor, 2)] {
            for trial in 0..40 {
                let n = 2 + (rng(&mut s) % 10) as usize;
                let mut ir = WordIr::new();
                let m = ir.add_module("top").unwrap();
                let ops: Vec<ValueId> = (0..n)
                    .map(|k| late(&mut ir, m, k, (rng(&mut s) % 7) as u32))
                    .collect();
                let y = nary(&mut ir, m, kind, &ops);
                output(&mut ir, m, "y", y);
                let l = lowered(&ir);
                let mut memo = BTreeMap::new();
                let arr: Vec<u32> = ops
                    .iter()
                    .map(|v| level(&l.bit, &mut memo, l.map.get(*v).unwrap()[0]))
                    .collect();
                let got = level(&l.bit, &mut memo, l.map.get(y).unwrap()[0]);
                assert_eq!(
                    got,
                    bound(&arr, d),
                    "{kind:?}, trial {trial}, arrivals {arr:?}"
                );
            }
        }
    }

    /// One tie: three inputs arrive together, so the two with the smallest literal IDs meet
    /// first and the third joins the result.
    #[test]
    fn ties_are_broken_by_literal_id() {
        for kind in [OpKind::And, OpKind::Or, OpKind::Xor] {
            let mut ir = WordIr::new();
            let m = ir.add_module("top").unwrap();
            let ins: Vec<ValueId> = (0..3)
                .map(|k| input(&mut ir, m, &format!("i{k}"), 1))
                .collect();
            let y = nary(&mut ir, m, kind, &ins);
            output(&mut ir, m, "y", y);
            let l = lowered(&ir);
            let mut lits: Vec<Lit> = ins.iter().map(|v| l.map.get(*v).unwrap()[0]).collect();
            lits.sort();
            let root = l.map.get(y).unwrap()[0].node();
            let [a, b] = l.bit.fanins(root);
            // The root reads the third literal and the gate of the two smallest.
            // (An OR is an AND of complements: compare the nodes.)
            let is_input = |x: Lit| lits.iter().any(|l| l.node() == x.node());
            let (inner, outer) = if is_input(a) { (b, a) } else { (a, b) };
            assert_eq!(outer.node(), lits[2].node(), "{kind:?}");
            let [p, q] = l.bit.fanins(inner.node());
            let mut pq = [p.node(), q.node()];
            pq.sort();
            assert_eq!(pq, [lits[0].node(), lits[1].node()], "{kind:?}");
        }
    }

    /// The result is the function of the left fold, proved by the sweep of `sc-check` (SAT)
    /// for the three gates, and the unit and the constant operands fold away.
    #[test]
    fn the_function_is_that_of_the_chain() {
        for kind in [OpKind::And, OpKind::Or, OpKind::Xor] {
            let build = |chain: bool| {
                let mut ir = WordIr::new();
                let m = ir.add_module("top").unwrap();
                let ops: Vec<ValueId> = (0..7)
                    .map(|k| late(&mut ir, m, k, (k as u32 * 3) % 4))
                    .collect();
                let y = if chain {
                    ops[1..]
                        .iter()
                        .fold(ops[0], |acc, o| nary(&mut ir, m, kind, &[acc, *o]))
                } else {
                    nary(&mut ir, m, kind, &ops)
                };
                output(&mut ir, m, "y", y);
                lowered(&ir)
            };
            let (tree, chain) = (build(false), build(true));
            let (ma, mb) = (top(&tree.bit), top(&chain.bit));
            let pairs = pair(
                &sc_check::comb_cut(&tree.bit, ma),
                &sc_check::comb_cut(&chain.bit, mb),
                &name_key(&tree.bit, ma),
                &name_key(&chain.bit, mb),
            )
            .unwrap();
            let opts = CheckOpts {
                sim_words: 4,
                budget: Budget::conflicts(1_000_000),
                escalation: 0,
                members: 1,
                local: false,
                seed: 5,
            };
            let rep = check_comb(
                (&tree.bit, ma),
                (&chain.bit, mb),
                &pairs,
                &opts,
                &mut BatSolver::new(),
                &Job::default(),
            )
            .unwrap();
            assert!(rep.all_equal(), "{kind:?}");
        }
    }

    /// Negative case: an operand that is a constant or repeats folds, and a single operand is
    /// itself, so no gate is made where the rule has nothing to merge.
    #[test]
    fn nothing_is_merged_for_one_operand_or_a_unit() {
        let mut ir = WordIr::new();
        let m = ir.add_module("top").unwrap();
        let a = input(&mut ir, m, "a", 1);
        let ones = konst(&mut ir, m, 1, 1);
        let zero = konst(&mut ir, m, 1, 0);
        let one = nary(&mut ir, m, OpKind::And, &[a, ones, ones]);
        let two = nary(&mut ir, m, OpKind::Or, &[a, a, zero]);
        let three = nary(&mut ir, m, OpKind::Xor, &[a, zero, zero]);
        for (k, v) in [one, two, three].into_iter().enumerate() {
            output(&mut ir, m, &format!("y{k}"), v);
        }
        let l = lowered(&ir);
        let a = l.map.get(a).unwrap()[0];
        for v in [one, two, three] {
            assert_eq!(l.map.get(v).unwrap()[0], a);
        }
        let t = top(&l.bit);
        assert_eq!(
            count(&l.bit, t, NodeKind::And) + count(&l.bit, t, NodeKind::Xor),
            0
        );
    }
}
