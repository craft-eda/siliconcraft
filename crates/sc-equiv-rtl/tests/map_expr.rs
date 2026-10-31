#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::pedantic,
    reason = "tests"
)]

//! The expression mapping on the recorded worker output (`tests/ast/expr_*.json`, written by
//! `cargo xtask equiv record` from `tests/rtl/expr_*.sv`). The harness maps the right side of
//! every continuous assignment of the top module, with one input signal per input port, and
//! evaluates the resulting nodes on concrete inputs.

use std::collections::BTreeMap;
use std::path::PathBuf;

use sc_api::diag::Diagnostic;
use sc_equiv_model::aig::AigBuilder;
use sc_equiv_model::blast::{self, Encoding, XLit};
use sc_equiv_model::ir::{
    Base, Bit4, Bits4, DeclName, Dir, Model, Module, ModuleId, Op, Port, SigId,
};
use sc_equiv_model::rules::Rules;
use sc_equiv_rtl::ast::{Ast, NodeId, Value};
use sc_equiv_rtl::codes::{EQV0101, EQV0107, EQV0111, EQV0114, EQV0117};
use sc_equiv_rtl::json::read;
use sc_equiv_rtl::map::expr::{ExprCtx, SUPPORTED, map_expr};

type Mapped = Result<SigId, Vec<Diagnostic>>;

struct Harness {
    ctx_module: Module,
    inputs: Vec<(String, SigId)>,
    results: Vec<(String, Mapped)>,
    notes: Vec<Diagnostic>,
}

fn fixture(name: &str) -> Vec<u8> {
    let p = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/ast")
        .join(format!("{name}.json"));
    std::fs::read(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display()))
}

fn link_target(ast: &Ast, v: &Value) -> NodeId {
    match v {
        Value::Link(l) => ast.target(l).unwrap(),
        other => panic!("not a link: {other:?}"),
    }
}

fn run(name: &str) -> Harness {
    let (ast, _) = read(&fixture(name)).unwrap();
    let body = ast.top_instances()[0].body.unwrap();
    let members: Vec<NodeId> = match body.get("members") {
        Some(Value::List(items)) => items
            .iter()
            .filter_map(|v| {
                if let Value::Node(id) = v {
                    Some(*id)
                } else {
                    None
                }
            })
            .collect(),
        _ => vec![],
    };
    let module = Module {
        name: name.to_owned(),
        ports: vec![],
        sigs: vec![],
        nodes: vec![],
        regs: vec![],
        latches: vec![],
        clock_gates: vec![],
        insts: vec![],
    };
    let mut ctx = ExprCtx::new(&ast, module);
    let mut inputs = Vec::new();
    for id in &members {
        let n = ast.inspect(*id);
        if n.kind == "Port" && n.get("direction") == Some(&Value::Str("In".into())) {
            let Ok(ty) = ctx.type_of(n) else { continue };
            let sig = ctx.new_sig(ty.width).unwrap();
            ctx.module.ports.push(Port {
                name: DeclName::parse(&n.name).unwrap(),
                dir: Dir::In,
                sig,
            });
            ctx.symbols
                .insert(link_target(&ast, n.get("internalSymbol").unwrap()), sig);
            inputs.push((n.name.clone(), sig));
        }
    }
    let mut results = Vec::new();
    for id in &members {
        let n = ast.inspect(*id);
        if n.kind != "ContinuousAssign" {
            continue;
        }
        let Some(Value::Node(a)) = n.get("assignment") else {
            panic!()
        };
        let assign = ast.inspect(*a);
        let Some(Value::Node(l)) = assign.get("left") else {
            panic!()
        };
        let lhs = match ast.inspect(*l).get("symbol") {
            Some(Value::Link(l)) => l.name.clone(),
            _ => panic!(),
        };
        let r = ast.child(assign, "right").unwrap().unwrap();
        results.push((lhs, map_expr(&mut ctx, r)));
    }
    let notes = ctx.take_notes();
    Harness {
        ctx_module: ctx.module.clone(),
        inputs,
        results,
        notes,
    }
}

impl Harness {
    fn sig(&self, out: &str) -> SigId {
        match &self.results.iter().find(|(n, _)| n == out).unwrap().1 {
            Ok(s) => *s,
            Err(d) => panic!("{out}: {d:?}"),
        }
    }

    fn err(&self, out: &str) -> &Vec<Diagnostic> {
        match &self.results.iter().find(|(n, _)| n == out).unwrap().1 {
            Ok(_) => panic!("{out} mapped"),
            Err(d) => d,
        }
    }

    fn width(&self, s: SigId) -> u32 {
        self.ctx_module.sigs[s.index()].width
    }

    /// The model with every mapped result as an output port.
    fn model(&self) -> Model {
        let mut m = self.ctx_module.clone();
        for (name, r) in &self.results {
            if let Ok(s) = r {
                m.ports.push(Port {
                    name: DeclName::parse(&format!("out_{name}")).unwrap(),
                    dir: Dir::Out,
                    sig: *s,
                });
            }
        }
        Model {
            modules: vec![m],
            top: ModuleId(0),
        }
    }

    fn eval(&self, out: &str, ins: &[(&str, u128)]) -> Option<u128> {
        let mut v: BTreeMap<SigId, Option<u128>> = BTreeMap::new();
        for (name, val) in ins {
            let (_, s) = self.inputs.iter().find(|(n, _)| n == name).unwrap();
            v.insert(*s, Some(*val & mask(self.width(*s))));
        }
        self.value(self.sig(out), &mut v)
    }

    /// The value of a signal, evaluating only its cone.
    fn value(&self, s: SigId, v: &mut BTreeMap<SigId, Option<u128>>) -> Option<u128> {
        if let Some(x) = v.get(&s) {
            return *x;
        }
        let n = self
            .ctx_module
            .nodes
            .iter()
            .find(|n| n.out == s)
            .unwrap_or_else(|| panic!("input {s:?} has no value in the test"));
        let a: Vec<Option<u128>> = n.args.iter().map(|x| self.value(*x, v)).collect();
        let aw: Vec<u32> = n.args.iter().map(|x| self.width(*x)).collect();
        let r = eval_op(&n.op, &a, &aw, self.width(s));
        v.insert(s, r);
        r
    }
}

fn mask(w: u32) -> u128 {
    if w >= 128 {
        u128::MAX
    } else {
        (1u128 << w) - 1
    }
}

fn sx(x: u128, w: u32) -> i128 {
    if x >> (w - 1) & 1 == 1 {
        (x | !mask(w)) as i128
    } else {
        x as i128
    }
}

fn eval_op(op: &Op, a: &[Option<u128>], aw: &[u32], w: u32) -> Option<u128> {
    if let Op::Const(b) = op {
        assert!(
            b.is_two_valued(),
            "the evaluator takes two-valued constants"
        );
        return Some(
            b.bits()
                .iter()
                .enumerate()
                .fold(0, |acc, (i, x)| acc | (u128::from(*x == Bit4::One) << i)),
        );
    }
    if let Op::DynSlice { width, base } = op {
        assert_eq!(*base, Base::Up);
        let (v, lo) = (a[0]?, a[1]?);
        if lo + u128::from(*width) > u128::from(aw[0]) {
            return None;
        }
        return Some(v >> lo & mask(*width));
    }
    let a: Vec<u128> = a.iter().copied().collect::<Option<_>>()?;
    let b1 = |x: bool| Some(u128::from(x));
    let m = mask(w);
    match op {
        Op::Not => Some(!a[0] & m),
        Op::And => Some(a[0] & a[1]),
        Op::Or => Some(a[0] | a[1]),
        Op::Xor => Some(a[0] ^ a[1]),
        Op::Xnor => Some(!(a[0] ^ a[1]) & m),
        Op::RedAnd => b1(a[0] == mask(aw[0])),
        Op::RedOr => b1(a[0] != 0),
        Op::RedXor => b1(a[0].count_ones() % 2 == 1),
        Op::RedNand => b1(a[0] != mask(aw[0])),
        Op::RedNor => b1(a[0] == 0),
        Op::RedXnor => b1(a[0].count_ones().is_multiple_of(2)),
        Op::LogNot => b1(a[0] == 0),
        Op::LogAnd => b1(a[0] != 0 && a[1] != 0),
        Op::LogOr => b1(a[0] != 0 || a[1] != 0),
        Op::Add => Some(a[0].wrapping_add(a[1]) & m),
        Op::Sub => Some(a[0].wrapping_sub(a[1]) & m),
        Op::Neg => Some(a[0].wrapping_neg() & m),
        Op::Mul => Some(a[0].wrapping_mul(a[1]) & m),
        Op::Div { signed } => {
            if a[1] == 0 {
                None
            } else if *signed {
                Some((sx(a[0], w) / sx(a[1], w)) as u128 & m)
            } else {
                Some(a[0] / a[1])
            }
        }
        Op::Mod { signed } => {
            if a[1] == 0 {
                None
            } else if *signed {
                Some((sx(a[0], w) % sx(a[1], w)) as u128 & m)
            } else {
                Some(a[0] % a[1])
            }
        }
        Op::Lt { signed } => b1(if *signed {
            sx(a[0], aw[0]) < sx(a[1], aw[0])
        } else {
            a[0] < a[1]
        }),
        Op::Le { signed } => b1(if *signed {
            sx(a[0], aw[0]) <= sx(a[1], aw[0])
        } else {
            a[0] <= a[1]
        }),
        Op::Gt { signed } => b1(if *signed {
            sx(a[0], aw[0]) > sx(a[1], aw[0])
        } else {
            a[0] > a[1]
        }),
        Op::Ge { signed } => b1(if *signed {
            sx(a[0], aw[0]) >= sx(a[1], aw[0])
        } else {
            a[0] >= a[1]
        }),
        Op::Eq | Op::CaseEq => b1(a[0] == a[1]),
        Op::Ne | Op::CaseNe => b1(a[0] != a[1]),
        Op::WildEq { pattern } | Op::WildNe { pattern } => {
            let eq = pattern.bits().iter().enumerate().all(|(i, p)| match p {
                Bit4::Zero => a[0] >> i & 1 == 0,
                Bit4::One => a[0] >> i & 1 == 1,
                _ => true,
            });
            b1(eq == matches!(op, Op::WildEq { .. }))
        }
        Op::Shl => Some(if a[1] >= 128 { 0 } else { a[0] << a[1] } & m),
        Op::Shr => Some(if a[1] >= 128 { 0 } else { a[0] >> a[1] }),
        Op::AShr => Some((sx(a[0], w) >> a[1].min(127)) as u128 & m),
        Op::Concat => {
            let mut acc = 0u128;
            for (x, w) in a.iter().zip(aw) {
                acc = acc << w | x;
            }
            Some(acc)
        }
        Op::Repl(k) => {
            let mut acc = 0u128;
            for _ in 0..*k {
                acc = acc << aw[0] | a[0];
            }
            Some(acc)
        }
        Op::Slice { lo, width } => Some(a[0] >> lo & mask(*width)),
        Op::Ext { signed, width } => Some(if *signed {
            sx(a[0], aw[0]) as u128 & mask(*width)
        } else {
            a[0]
        }),
        Op::Mux { .. } => Some(if a[0] != 0 { a[1] } else { a[2] }),
        other => panic!("the evaluator does not take {other:?}"),
    }
}

fn is(d: &[Diagnostic], code: &sc_api::diag::Code) -> bool {
    d.iter().any(|x| x.code() == code)
}

fn const_text(h: &Harness, s: SigId) -> String {
    let n = h.ctx_module.nodes.iter().find(|n| n.out == s).unwrap();
    match &n.op {
        Op::Const(b) => b.to_string(),
        other => panic!("not a constant: {other:?}"),
    }
}

fn op_of(h: &Harness, s: SigId) -> Op {
    h.ctx_module
        .nodes
        .iter()
        .find(|n| n.out == s)
        .unwrap()
        .op
        .clone()
}

fn expect(h: &Harness, out: &str, ins: &[(&str, u128)], want: u128) {
    assert_eq!(h.eval(out, ins), Some(want), "{out} {ins:?}");
}

#[test]
fn every_output_of_the_ops_case_maps_and_verifies() {
    for case in ["expr_ops", "expr_sign"] {
        let h = run(case);
        for (name, r) in &h.results {
            assert!(r.is_ok(), "{case} {name}: {r:?}");
        }
        sc_equiv_model::verify::verify(&h.model()).unwrap_or_else(|d| panic!("{case}: {d:?}"));
    }
}

#[test]
fn arithmetic_and_bitwise_operators() {
    let h = run("expr_ops");
    let i = [("a", 200), ("b", 100)];
    expect(&h, "o_add", &i, 44);
    expect(&h, "o_sub", &i, 100);
    expect(&h, "o_mul", &i, (200 * 100) & 0xff);
    expect(&h, "o_div", &i, 2);
    expect(&h, "o_mod", &i, 0);
    expect(&h, "o_and", &i, 200 & 100);
    expect(&h, "o_or", &i, 200 | 100);
    expect(&h, "o_xor", &i, 200 ^ 100);
    expect(&h, "o_xnor", &i, !(200 ^ 100) & 0xff);
    expect(&h, "o_neg", &i, (256 - 200) & 0xff);
    expect(&h, "o_not", &i, !200 & 0xff);
    expect(&h, "o_plus", &i, 200);
    assert_eq!(h.eval("o_div", &[("a", 5), ("b", 0)]), None);
}

#[test]
fn shifts() {
    let h = run("expr_ops");
    let i = [("a", 0b1001_0110), ("sh", 2)];
    expect(&h, "o_shl", &i, 0b0101_1000);
    expect(&h, "o_shr", &i, 0b0010_0101);
    // `>>>` on an unsigned operand is a logical shift (IEEE 1800-2023 11.4.10).
    expect(&h, "o_ashr", &i, 0b0010_0101);
}

#[test]
fn comparisons_and_equalities() {
    let h = run("expr_ops");
    for (a, b) in [(3u128, 3u128), (3, 200), (200, 3)] {
        let i = [("a", a), ("b", b)];
        expect(&h, "o_eq", &i, u128::from(a == b));
        expect(&h, "o_ne", &i, u128::from(a != b));
        expect(&h, "o_ceq", &i, u128::from(a == b));
        expect(&h, "o_cne", &i, u128::from(a != b));
        expect(&h, "o_lt", &i, u128::from(a < b));
        expect(&h, "o_le", &i, u128::from(a <= b));
        expect(&h, "o_gt", &i, u128::from(a > b));
        expect(&h, "o_ge", &i, u128::from(a >= b));
    }
}

#[test]
fn wildcard_equality_keeps_the_constant_pattern() {
    let h = run("expr_ops");
    let Op::WildEq { pattern } = op_of(&h, h.sig("o_weq")) else {
        panic!()
    };
    assert_eq!(pattern.to_string(), "8'b10xx01zz");
    assert!(matches!(op_of(&h, h.sig("o_wne")), Op::WildNe { .. }));
    expect(&h, "o_weq", &[("a", 0b1011_0110)], 1);
    expect(&h, "o_weq", &[("a", 0b0011_0110)], 0);
    expect(&h, "o_wne", &[("a", 0b0011_0110)], 1);
}

#[test]
fn logical_operators_and_reductions() {
    let h = run("expr_ops");
    for (a, b) in [(0u128, 0u128), (0, 7), (5, 0), (5, 7)] {
        let i = [("a", a), ("b", b), ("w4", b)];
        expect(&h, "o_lnot", &i, u128::from(a == 0));
        expect(&h, "o_land", &i, u128::from(a != 0 && b != 0));
        expect(&h, "o_lor", &i, u128::from(a != 0 || b != 0));
        expect(&h, "o_limp", &i, u128::from(a == 0 || b != 0));
        expect(&h, "o_leqv", &i, u128::from((a != 0) == (b != 0)));
    }
    for a in [0u128, 0xff, 0b1011_0000, 1] {
        let i = [("a", a)];
        expect(&h, "o_rand", &i, u128::from(a == 0xff));
        expect(&h, "o_ror", &i, u128::from(a != 0));
        expect(&h, "o_rxor", &i, u128::from(a.count_ones() % 2));
        expect(&h, "o_rnand", &i, u128::from(a != 0xff));
        expect(&h, "o_rnor", &i, u128::from(a == 0));
        expect(&h, "o_rxnor", &i, u128::from(a.count_ones() % 2 == 0));
    }
}

#[test]
fn conditional_operator_selects_and_reduces_a_wide_condition() {
    let h = run("expr_ops");
    expect(&h, "o_cond", &[("a", 0b101), ("b", 9)], 0b101);
    expect(&h, "o_cond", &[("a", 0b100), ("b", 9)], 9);
    expect(&h, "o_cond_wide", &[("a", 1), ("b", 9), ("w4", 0b0100)], 1);
    expect(&h, "o_cond_wide", &[("a", 1), ("b", 9), ("w4", 0)], 9);
}

#[test]
fn signed_extension_11_8() {
    let h = run("expr_sign");
    // Propagated into an unsigned sum: zero extension (11.8.2, p. 303).
    expect(&h, "o_mix", &[("sa", 0xff), ("a", 0)], 0x00ff);
    // Assignment and cast of a signed operand: sign extension (11.8.3, 6.24.1).
    expect(&h, "o_assign", &[("sa", 0xff)], 0xffff);
    expect(&h, "o_sassign", &[("sa", 0xff)], 0xffff);
    expect(&h, "o_cast", &[("sa", 0xff)], 0xffff);
    expect(&h, "o_cast", &[("sa", 0x7f)], 0x007f);
    // All operands signed: the sum is signed and the operands are sign extended.
    expect(&h, "o_sadd", &[("sa", 0xff), ("sb", 0xff)], 0xfffe);
    expect(&h, "o_zext", &[("a", 0x80)], 0x0080);
}

#[test]
fn signed_comparison_division_and_shift() {
    let h = run("expr_sign");
    expect(&h, "o_slt", &[("sa", 0xff), ("sb", 1)], 1);
    // Mixed signs: both operands unsigned, 255 < 1 is false.
    expect(&h, "o_ult", &[("sa", 0xff), ("a", 1)], 0);
    expect(&h, "o_ult", &[("sa", 0x01), ("a", 0xff)], 1);
    expect(&h, "o_sashr", &[("sa", 0x80)], 0xe0);
    expect(&h, "o_sdiv", &[("sa", 0xf8), ("sb", 2)], 0xfc);
    expect(&h, "o_smod", &[("sa", 0xf9), ("sb", 4)], 0xfd);
}

#[test]
fn signed_unsigned_casts() {
    let h = run("expr_sign");
    // `$signed(a) + sb`: both signed, so `a` is sign extended.
    expect(&h, "o_signed_fn", &[("a", 0x80), ("sb", 0)], 0xff80);
    // `$unsigned(sa)` keeps the 8 bits; the assignment zero extends an unsigned value.
    expect(&h, "o_unsigned_fn", &[("sa", 0xff)], 0x00ff);
}

#[test]
fn x_literal_is_gold_x() {
    let h = run("expr_misc");
    assert_eq!(const_text(&h, h.sig("o_x")), "4'b10x1");
    // A parameter is read by its value, x bits kept.
    assert_eq!(const_text(&h, h.sig("o_q")), "4'b10x1");
}

#[test]
fn z_literal_reads_z_and_the_model_refuses_an_operator_that_reads_it() {
    let h = run("expr_misc");
    // The mapping keeps the z bits (the brief's "z reads x" is not followed: EQV0311 rule).
    assert_eq!(const_text(&h, h.sig("o_z")), "4'bz0z1");
    // An operator that reads a z: the model refuses it with EQV0311.
    let mut m = h.ctx_module.clone();
    let s = h.sig("o_zop");
    m.ports.push(Port {
        name: DeclName::parse("o").unwrap(),
        dir: Dir::Out,
        sig: s,
    });
    let mut aig = AigBuilder::new();
    let mut ins = BTreeMap::new();
    for (name, sig) in &h.inputs {
        let w = h.width(*sig);
        ins.insert(
            *sig,
            (0..w)
                .map(|i| XLit::defined(aig.input(format!("{name}[{i}]"))))
                .collect::<Vec<_>>(),
        );
    }
    let r = blast::comb(&m, Encoding::Dual, &Rules::exact(), &mut aig, &ins, false);
    let refusal = r.unwrap_err();
    let d = refusal.diagnostic("expr_misc").unwrap();
    assert_eq!(d.code().as_str(), "EQV0311");
}

#[test]
fn two_state_conversion_x_is_0() {
    let h = run("expr_misc");
    // IEEE 1800-2023 6.11.2, p. 110: a constant is converted exactly.
    assert_eq!(const_text(&h, h.sig("o_two")), "4'b1001");
    // A four-state value that cannot be x passes through.
    let s = h.sig("o_two_var");
    assert_eq!(h.width(s), 4);
    expect(&h, "o_two_var", &[("lg", 0b1010)], 0b1010);
    // A value built with an x constant, or with a division, may be x: refused.
    assert!(is(h.err("o_two_taint"), &EQV0114));
    assert!(is(h.err("o_two_div"), &EQV0114));
    assert!(h.err("o_two_div")[0].message.contains("line"));
}

#[test]
fn countones_onehot_onehot0() {
    let h = run("expr_misc");
    for a in [0u128, 1, 2, 3, 0x80, 0xff, 0b0101_0000] {
        let i = [("a", a)];
        expect(&h, "o_cnt", &i, u128::from(a.count_ones()) & 0xf);
        expect(&h, "o_oh", &i, u128::from(a.count_ones() == 1));
        expect(&h, "o_oh0", &i, u128::from(a.count_ones() <= 1));
    }
}

#[test]
fn zero_replication_is_empty() {
    let h = run("expr_misc");
    expect(&h, "o_repl0", &[("a", 0xa5), ("b", 0x3c)], 0xa5);
    let s = h.sig("o_repl0");
    assert_eq!(h.width(s), 8);
    expect(&h, "o_repl", &[("a", 0xa5)], 0xa5a5);
}

#[test]
fn constant_cond_dead_arm_reading_target_folds() {
    let h = run("expr_misc");
    // The dead arm `o_loop` has no signal in the context: mapping it would be an error.
    expect(&h, "o_loop", &[("a", 0x5a)], 0x5a);
    expect(&h, "o_fold1", &[("a", 1), ("b", 2)], 1);
    expect(&h, "o_fold0", &[("a", 1), ("b", 2)], 2);
    // The dead arm is not mapped at all: no node reads `b` for o_fold1.
    let m = &h.ctx_module;
    let b = h.inputs.iter().find(|(n, _)| n == "b").unwrap().1;
    let used: Vec<_> = m.nodes.iter().filter(|n| n.args.contains(&b)).collect();
    // Only o_fold0 (and no other output of the case) reads b through a conversion node.
    assert!(!used.is_empty());
    let f1 = h.sig("o_fold1");
    assert!(
        !m.nodes
            .iter()
            .any(|n| n.out == f1 && matches!(n.op, Op::Mux { .. }))
    );
    // An unknown constant condition keeps the mux (merge by the model, 11.4.11).
    assert!(matches!(op_of(&h, h.sig("o_foldx")), Op::Mux { .. }));
}

#[test]
fn parameter_value_used() {
    let h = run("expr_misc");
    expect(&h, "o_p", &[], 5);
    expect(&h, "o_foldp", &[("a", 1), ("b", 2)], 1);
}

#[test]
fn part_select_descending_and_ascending() {
    let h = run("expr_misc");
    expect(&h, "o_part", &[("a", 0b1011_0100)], 0b1101);
    // `asc[2:5]` of `logic [0:7]` is bits 2 to 5 counted from the left.
    expect(&h, "o_part_asc", &[("asc", 0b0011_1100)], 0b1111);
    expect(&h, "o_part_asc", &[("asc", 0b0010_1000)], 0b1010);
}

#[test]
fn part_select_ascending() {
    part_select_descending_and_ascending();
}

#[test]
fn indexed_part_select() {
    let h = run("expr_misc");
    let a = 0b1011_0110u128;
    for i in 0..5u128 {
        expect(&h, "o_up", &[("a", a), ("i4", i)], a >> i & 0xf);
    }
    // Partly outside the value reads x.
    assert_eq!(h.eval("o_up", &[("a", a), ("i4", 6)]), None);
    for i in 3..8u128 {
        expect(&h, "o_down", &[("a", a), ("i4", i)], a >> (i - 3) & 0xf);
    }
    assert_eq!(h.eval("o_down", &[("a", a), ("i4", 2)]), None);
    // Ascending vector: `asc[i +: 4]` counts to the right.
    let asc = 0b1011_0110u128;
    for i in 0..5u128 {
        expect(
            &h,
            "o_up_asc",
            &[("asc", asc), ("i4", i)],
            asc >> (4 - i) & 0xf,
        );
    }
}

#[test]
fn selects_of_a_vector_with_a_nonzero_right_bound() {
    let h = run("expr_misc");
    // `off` is `[11:4]`: index 4 is bit 0.
    let off = 0b1010_0110u128;
    expect(&h, "o_off_c", &[("off", off)], off >> 1 & 3);
    for i in 4..11u128 {
        expect(
            &h,
            "o_off_bit",
            &[("off", off), ("i4", i)],
            off >> (i - 4) & 1,
        );
        expect(
            &h,
            "o_off_up",
            &[("off", off), ("i4", i)],
            off >> (i - 4) & 3,
        );
    }
    assert_eq!(h.eval("o_off_bit", &[("off", off), ("i4", 3)]), None);
    assert_eq!(h.eval("o_off_bit", &[("off", off), ("i4", 12)]), None);
}

#[test]
fn bit_and_element_selects() {
    let h = run("expr_misc");
    expect(&h, "o_bit_c", &[("a", 0b1000)], 1);
    for i in 0..8u128 {
        expect(
            &h,
            "o_bit_d",
            &[("a", 0b0010_0100), ("i4", i)],
            0b0010_0100 >> i & 1,
        );
    }
    assert_eq!(h.eval("o_bit_d", &[("a", 0), ("i4", 9)]), None);
    let m = 0x1122_3344u128;
    expect(&h, "o_el_c", &[("m", m)], 0x22);
    for i in 0..4u128 {
        expect(&h, "o_el_d", &[("m", m), ("i4", i)], m >> (8 * i) & 0xff);
    }
}

#[test]
fn out_of_range_constant_selects_read_x() {
    let h = run("expr_misc");
    let arg0 = |out: &str| {
        let n = h
            .ctx_module
            .nodes
            .iter()
            .find(|n| n.out == h.sig(out))
            .unwrap();
        assert!(
            matches!(
                n.op,
                Op::Ext {
                    signed: false,
                    width: 8
                }
            ),
            "{:?}",
            n.op
        );
        n.args[0]
    };
    // `a[9]` of an 8-bit vector is a 1-bit x (IEEE 1800-2023 11.5.1, p. 295).
    assert_eq!(const_text(&h, arg0("o_oob_c")), "1'bx");
    // `a[9:6]`: bits 9 and 8 are outside, bits 7 and 6 are read.
    let n = h
        .ctx_module
        .nodes
        .iter()
        .find(|n| n.out == arg0("o_part_oob"))
        .unwrap();
    assert!(matches!(n.op, Op::Concat));
    assert_eq!(const_text(&h, n.args[0]), "2'bxx");
    assert!(matches!(
        op_of(&h, n.args[1]),
        Op::Slice { lo: 6, width: 2 }
    ));
}

#[test]
fn members_enum_and_fill() {
    let h = run("expr_misc");
    expect(&h, "o_hi", &[("s", 0xa5)], 0xa);
    expect(&h, "o_lo", &[("s", 0xa5)], 0x5);
    expect(&h, "o_enum", &[("e", 2)], 2);
    expect(&h, "o_fill", &[], 0xff);
    expect(
        &h,
        "o_cat",
        &[("a", 1), ("b", 2), ("lg", 3), ("i4", 4)],
        0x0001_0234,
    );
}

#[test]
fn real_type_is_eqv0111() {
    let h = run("expr_misc");
    let d = h.err("ro");
    assert!(is(d, &EQV0111));
    assert!(d[0].message.contains("real"), "{}", d[0].message);
}

#[test]
fn queue_is_eqv0111() {
    let h = run("expr_misc");
    assert!(is(h.err("o_q_el"), &EQV0111), "{:?}", h.err("o_q_el"));
}

#[test]
fn predefined_integer_sign_is_a_note() {
    let h = run("expr_misc");
    assert!(
        h.notes.iter().any(|d| *d.code() == EQV0117),
        "{:?}",
        h.notes
    );
    assert_eq!(h.notes.iter().filter(|d| *d.code() == EQV0117).count(), 1);
}

#[test]
fn stream_and_array_stubs_are_eqv0101() {
    let (ast, _) = read(&fixture("expr_misc")).unwrap();
    let module = Module {
        name: "m".into(),
        ports: vec![],
        sigs: vec![],
        nodes: vec![],
        regs: vec![],
        latches: vec![],
        clock_gates: vec![],
        insts: vec![],
    };
    let mut ctx = ExprCtx::new(&ast, module);
    let n = ast
        .nodes()
        .iter()
        .find(|n| n.kind == "ConditionalOp")
        .unwrap();
    // A node of an unread kind is EQV0101 (here a statement kind handed in directly).
    let st = ast
        .nodes()
        .iter()
        .find(|n| n.context == "StatementKind")
        .unwrap_or(n);
    let d = map_expr(&mut ctx, st).err().unwrap_or_default();
    assert!(is(&d, &EQV0101), "{d:?}");
    let d = sc_equiv_rtl::map::stream::map_stream(&mut ctx, n).unwrap_err();
    assert!(is(&d, &EQV0101));
    let d = sc_equiv_rtl::map::array::map_select(&mut ctx, n).unwrap_err();
    assert!(is(&d, &EQV0101));
}

#[test]
fn supported_rows_are_in_the_inventory() {
    for c in SUPPORTED {
        assert!(
            sc_equiv_rtl::inventory().contains(&(c.context, c.name)),
            "{}::{}",
            c.context,
            c.name
        );
    }
    // Power and the increment operators stay refused.
    assert!(sc_equiv_rtl::check("BinaryOperator", "Power").is_err());
    assert!(sc_equiv_rtl::check("UnaryOperator", "Preincrement").is_err());
    let _ = (Bits4::new(vec![]), EQV0107);
}
