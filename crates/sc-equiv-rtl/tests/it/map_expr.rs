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
use sc_equiv_model::rules::{Mutation, Rules};
use sc_equiv_rtl::ast::{Ast, NodeId, Value};
use sc_equiv_rtl::codes::{
    EQV0101, EQV0107, EQV0111, EQV0117, EQV0118, EQV0120, EQV0125, EQV0135, EQV0139, EQV0157,
    EQV0158, EQV0159,
};
use sc_equiv_rtl::json::read;
use sc_equiv_rtl::map::expr::{ExprCtx, SUPPORTED, map_expr};

type Mapped = Result<SigId, Vec<Diagnostic>>;

struct Harness {
    ctx_module: Module,
    inputs: Vec<(String, SigId)>,
    results: Vec<(String, Mapped)>,
}

fn fixture(name: &str) -> Vec<u8> {
    let p = PathBuf::from(crate::manifest_dir())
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

/// What is left of the members `isSigned` and `conversionKind` of a recorded file. The worker
/// writes both; a test that needs a file without them takes them out.
#[derive(Clone, Default)]
struct Aug {
    /// Keep `isSigned` on predefined integer types and packed aggregates.
    signs: bool,
    /// Keep `conversionKind` on every conversion.
    kinds: bool,
}

impl Aug {
    fn full() -> Aug {
        Aug {
            signs: true,
            kinds: true,
        }
    }
}

type J = serde_json::Value;

fn strip_walk(v: &mut J, aug: &Aug) {
    match v {
        J::Object(o) => {
            match o.get("kind").and_then(J::as_str) {
                Some("PredefinedIntegerType" | "PackedStructType" | "PackedUnionType")
                    if !aug.signs =>
                {
                    o.remove("isSigned");
                }
                Some("Conversion") if !aug.kinds => {
                    o.remove("conversionKind");
                }
                _ => {}
            }
            o.values_mut().for_each(|x| strip_walk(x, aug));
        }
        J::Array(a) => a.iter_mut().for_each(|x| strip_walk(x, aug)),
        _ => {}
    }
}

/// The first node of a kind and name, as written in full.
fn first_node(v: &J, kind: &str, name: &str) -> Option<J> {
    match v {
        J::Object(o) => {
            if o.get("kind") == Some(&J::from(kind)) && o.get("name") == Some(&J::from(name)) {
                return Some(v.clone());
            }
            o.values().find_map(|x| first_node(x, kind, name))
        }
        J::Array(a) => a.iter().find_map(|x| first_node(x, kind, name)),
        _ => None,
    }
}

fn augmented(name: &str, aug: &Aug) -> Vec<u8> {
    let mut v: J = serde_json::from_slice(&fixture(name)).unwrap();
    strip_walk(&mut v, aug);
    serde_json::to_vec(&v).unwrap()
}

fn run(name: &str) -> Harness {
    run_with(name, &Aug::full())
}

fn run_with(name: &str, aug: &Aug) -> Harness {
    run_bytes(name, &augmented(name, aug))
}

fn run_bytes(name: &str, bytes: &[u8]) -> Harness {
    let (ast, _) = read(bytes).unwrap();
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
            // An input of the top module is never x.
            ctx.mark_defined(sig);
            inputs.push((n.name.clone(), sig));
        }
    }
    // A variable or net that is not a port: the signal exists before its driver is mapped
    // (a forward reference) and nothing proves it defined.
    for id in &members {
        let n = ast.inspect(*id);
        if matches!(n.kind.as_str(), "Variable" | "Net")
            && !ctx.symbols.contains_key(id)
            && let Ok(ty) = ctx.type_of(n)
        {
            let sig = ctx.new_sig(ty.width).unwrap();
            ctx.symbols.insert(*id, sig);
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
    Harness {
        ctx_module: ctx.module.clone(),
        inputs,
        results,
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
            wires: std::collections::BTreeMap::new(),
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
        if let Op::Mux { .. } = n.op {
            // Only the selected arm is evaluated: the other may read outside a value.
            let r = match self.value(n.args[0], v) {
                Some(sel) => self.value(n.args[if sel != 0 { 1 } else { 2 }], v),
                None => None,
            };
            v.insert(s, r);
            return r;
        }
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
    // The evaluator keeps an x as `None` for the whole value; the conversion reads it as 0.
    if let Op::TwoState = op {
        return Some(a[0].unwrap_or(0));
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

/// The power of constant operands is the constant of Table 11-4 (IEEE 1800-2023 11.4.3); a
/// power of a value is refused.
#[test]
fn power_of_constants_follows_table_11_4() {
    let h = run("expr_power");
    for (out, want) in [
        ("p_pos", 27),
        ("p_wrap", 625 % 256),
        ("p_neg", 0),
        ("p_m1_even", 1),
        ("p_m1_odd", 255),
        ("p_one", 1),
        ("p_zz", 1),
    ] {
        expect(&h, out, &[], want);
    }
    assert_eq!(const_text(&h, h.sig("p_zero")), "8'bxxxxxxxx");
    let d = h.err("p_var");
    assert!(is(d, &EQV0159), "{d:?}");
    assert!(d[0].message.contains("power"), "{d:?}");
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
fn two_state_conversion_of_a_constant_x_is_0_and_a_run_time_x_stays() {
    let h = run("expr_misc");
    // IEEE 1800-2023 6.11.2, p. 110: a constant is converted exactly.
    assert_eq!(const_text(&h, h.sig("o_two")), "4'b1001");
    // A four-state value that cannot be x passes through.
    let s = h.sig("o_two_var");
    assert_eq!(h.width(s), 4);
    expect(&h, "o_two_var", &[("lg", 0b1010)], 0b1010);
    // A value built with an x constant, or with a division, may be x: the conversion passes the
    // x on (the don't care rule of the semantics page), so both map.
    h.sig("o_two_taint");
    h.sig("o_two_div");
    expect(&h, "o_two_div", &[("a", 6), ("b", 3)], 2);
    assert_eq!(h.eval("o_two_div", &[("a", 6), ("b", 0)]), None);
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

/// slang types a select against the declared direction in a branch that is never evaluated, so
/// the conditional is no `Invalid` node and the live arm has the width of its context.
#[test]
fn a_reversed_select_in_a_dead_arm_leaves_the_live_arm() {
    let h = run("expr_dead_select");
    let ins = [("x", 0xd), ("a", 0x9), ("r", 0x6)];
    expect(&h, "zero", &ins, 0);
    expect(&h, "live", &ins, 0x9);
    expect(&h, "sum", &ins, 0x16);
    expect(&h, "ascending", &ins, 0x9);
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
fn a_node_of_another_kind_is_refused() {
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
    assert!(is(&d, &EQV0139));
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
    // A kind outside the table stays refused.
    assert!(sc_equiv_rtl::check("BinaryOperator", "NoSuchOperator").is_err());
    let _ = (Bits4::new(vec![]), EQV0107);
}

// ---- soundness rules ----

#[test]
fn missing_sign_members_are_eqv0117() {
    let aug = Aug {
        signs: false,
        kinds: true,
    };
    let h = run_with("expr_signed", &aug);
    let d = h.err("o_uw");
    assert!(is(d, &EQV0117), "{d:?}");
    assert!(
        d[0].message.contains("PredefinedIntegerType"),
        "{}",
        d[0].message
    );
    let d = h.err("o_sext");
    assert!(is(d, &EQV0117), "{d:?}");
    assert!(
        d[0].message.contains("PackedStructType"),
        "{}",
        d[0].message
    );
}

#[test]
fn int_unsigned_and_packed_signed_struct_are_read_from_the_members() {
    let h = run("expr_signed");
    expect(&h, "o_uw", &[("u", 0xffff_ffff)], 0x0000_0000_ffff_ffff);
    expect(&h, "o_iw", &[("i", 0xffff_ffff)], u64::MAX.into());
    // `u > i`: both operands unsigned, 4294967295 > 1.
    expect(&h, "o_ucmp", &[("u", 0xffff_ffff), ("i", 1)], 1);
    expect(&h, "o_scmp", &[("i", 0xffff_ffff)], 0);
    expect(&h, "o_scmp", &[("i", 2)], 1);
    expect(&h, "o_sext", &[("ss", 0x80)], 0xff80);
    expect(&h, "o_sext", &[("ss", 0x7f)], 0x007f);
}

#[test]
fn a_widening_sign_change_without_conversion_kind_is_eqv0118() {
    let aug = Aug {
        signs: true,
        kinds: false,
    };
    let h = run_with("expr_sign", &aug);
    for out in ["o_mix", "o_cast"] {
        assert!(is(h.err(out), &EQV0118), "{out}: {:?}", h.err(out));
    }
    // Same sign, or no widening: the kind is not needed.
    h.sig("o_zext");
    h.sig("o_sadd");
    h.sig("o_ult");
}

#[test]
fn a_wire_that_may_be_x_converts_to_two_state_in_either_order_and_stays_x() {
    let h = run("expr_taint");
    for out in ["y1", "y2"] {
        // The wires `w1` and `w2` are undriven in this harness: the conversion maps and adds
        // no `TwoState` node.
        let s = h.sig(out);
        assert!(h.ctx_module.nodes.iter().all(|n| n.op != Op::TwoState));
        assert_eq!(h.width(s), 32);
    }
}

#[test]
fn bit_count_of_a_value_that_may_be_x_is_eqv0120() {
    let h = run("expr_taint");
    assert!(is(h.err("c1"), &EQV0120));
    expect(&h, "c2", &[("a", 0b0110_1000)], 3);
}

#[test]
fn two_state_selects_read_zero_outside() {
    let h = run("expr_taint");
    let bv = 0b1010_0101u128;
    for i in 0..16u128 {
        expect(
            &h,
            "s_bit",
            &[("bv", bv), ("i4", i)],
            if i < 8 { bv >> i & 1 } else { 0 },
        );
    }
    for i in 0..16u128 {
        let want = if i < 8 { (bv >> i) & 0xf } else { 0 };
        expect(&h, "s_part", &[("bv", bv), ("i4", i)], want);
    }
    // A negative offset reads the bits that lie inside: `bv[-2 +: 4]` is {bv[1:0], 2'b00}.
    expect(&h, "s_neg", &[("bv", 0xff), ("ii", 0xffff_fffe)], 0b1100);
    expect(&h, "s_neg", &[("bv", 0xff), ("ii", 0xffff_fffd)], 0b1000);
    expect(&h, "s_neg", &[("bv", 0xff), ("ii", 0xffff_fffb)], 0);
    expect(&h, "s_c", &[], 0);
    expect(&h, "s_pc", &[("bv", 0xff)], 0b0011);
    // The index `xi` may be x (a division by zero): the select is mapped and keeps the x (a
    // deviation from 11.5.1, p. 295; the value of an index with an x bit is checked on the model
    // in `map_array.rs`).
    let s_xi = h.sig("s_xi");
    let driver = h.ctx_module.nodes.iter().find(|n| n.out == s_xi).unwrap();
    assert_ne!(driver.op, Op::TwoState);

    // A four-state value still reads x outside.
    assert_eq!(h.eval("l_bit", &[("lv", 0xff), ("i4", 9)]), None);
    expect(&h, "l_bit", &[("lv", 0b100), ("i4", 2)], 1);
}

#[test]
fn a_dynamic_offset_constant_that_does_not_fit_is_eqv0135() {
    let h = run("expr_taint");
    let d = h.err("h_bit");
    assert!(is(d, &EQV0135), "{d:?}");
    assert!(!is(d, &EQV0111));
}

fn assignment_of<'a>(v: &'a mut J, lhs: &str) -> Option<&'a mut J> {
    match v {
        J::Object(o) => {
            if o.get("kind") == Some(&J::from("ContinuousAssign")) {
                let a = o.get_mut("assignment")?;
                let name = a["left"]["symbol"].as_str().unwrap_or("").to_owned();
                return name.ends_with(&format!(" {lhs}")).then_some(a);
            }
            o.values_mut().find_map(|x| assignment_of(x, lhs))
        }
        J::Array(a) => a.iter_mut().find_map(|x| assignment_of(x, lhs)),
        _ => None,
    }
}

fn nested_not(levels: usize) -> Vec<u8> {
    let mut v: J = serde_json::from_slice(&augmented("expr_ops", &Aug::full())).unwrap();
    let a = assignment_of(&mut v, "o_not").unwrap();
    let base = a["right"].clone();
    let mut cur = base.clone();
    for _ in 1..levels {
        let mut next = base.clone();
        next["operand"] = cur;
        cur = next;
    }
    a["right"] = cur;
    serde_json::to_vec(&v).unwrap()
}

#[test]
fn the_depth_cap_fits_the_default_test_stack_and_has_its_own_code() {
    // A test thread has 2 MiB; the cap is met just below and above.
    let h = run_bytes("expr_ops", &nested_not(510));
    assert!(h.results.iter().any(|(n, r)| n == "o_not" && r.is_ok()));
    let h = run_bytes("expr_ops", &nested_not(520));
    let d = h.err("o_not");
    assert!(is(d, &EQV0125), "{d:?}");
    assert!(!is(d, &EQV0101));
}

/// The nesting on the right of a binary operator is on the stack too.
#[test]
fn right_operands_at_the_cap_fit_the_default_test_stack() {
    let nested = |levels: usize| {
        let mut v: J = serde_json::from_slice(&augmented("expr_ops", &Aug::full())).unwrap();
        let a = assignment_of(&mut v, "o_add").unwrap();
        let base = a["right"].clone();
        assert_eq!(base["kind"], "BinaryOp");
        for _ in 1..levels {
            let mut next = base.clone();
            next["right"] = a["right"].take();
            a["right"] = next;
        }
        run_bytes("expr_ops", &serde_json::to_vec(&v).unwrap())
    };
    let h = nested(510);
    assert!(h.results.iter().any(|(n, r)| n == "o_add" && r.is_ok()));
    assert!(is(nested(520).err("o_add"), &EQV0125));
}

/// Makes each `x - y` of a file a chain of `levels` operators, `((x - y) - y) - ..`.
fn lengthen(v: &mut J, levels: usize) {
    if v["kind"] == "BinaryOp" && v["op"] == "Subtract" {
        let base = v.take();
        *v = base.clone();
        for _ in 1..levels {
            let mut next = base.clone();
            next["left"] = v.take();
            *v = next;
        }
        return;
    }
    match v {
        J::Object(o) => o.values_mut().for_each(|x| lengthen(x, levels)),
        J::Array(a) => a.iter_mut().for_each(|x| lengthen(x, levels)),
        _ => {}
    }
}

/// A chain of binary operators associates left (11.3.2) and is one level of the expression, in an
/// assignment, a loop, a condition and a clocked block: its length is not on the stack of 2 MiB. The
/// longest chain is near the depth that the reader accepts.
#[test]
fn a_chain_of_binary_operators_is_no_nesting() {
    for levels in [1, 2, 600, 8000] {
        let mut v: J = serde_json::from_slice(&fixture("expr_chain")).unwrap();
        lengthen(&mut v, levels);
        let (ast, _) = read(&serde_json::to_vec(&v).unwrap()).unwrap();
        let m = sc_equiv_rtl::map::map(&ast, "expr_chain", None, &Rules::exact()).unwrap();
        sc_equiv_model::verify::verify(&m).unwrap();
        let n = levels as u8;
        for (a, b) in [
            (0x35u8, 3u8),
            (0xf0, 0x1d),
            (n.wrapping_mul(7).wrapping_add(3), 7),
        ] {
            let ins = [
                ("rst_n", "1".to_owned()),
                ("a", format!("{a:08b}")),
                ("b", format!("{b:08b}")),
            ];
            let ins: Vec<(&str, &str)> = ins.iter().map(|(k, v)| (*k, v.as_str())).collect();
            let got = crate::map_ff::run_with(&m, "clk", &[&ins, &ins], &Rules::exact());
            let y = a.wrapping_sub(b.wrapping_mul(n));
            let part = |x: u8| x.wrapping_sub((b & 15).wrapping_mul(n)) & 15;
            let last = got.last().unwrap();
            assert_eq!(last["o_net"], format!("{y:08b}"), "{levels}");
            assert_eq!(last["o_mix"], format!("{:08b}", y ^ b), "{levels}");
            assert_eq!(last["o_reg"], format!("{y:08b}"), "{levels}");
            assert_eq!(last["o_if"], if y == 3 { "1" } else { "0" }, "{levels}");
            let halves = part(a >> 4) << 4 | part(a & 15);
            assert_eq!(last["o_comb"], format!("{halves:08b}"), "{levels}");
        }
    }
}

/// The seeded fault reads `(a - b) ^ b` as `(a ^ b) - b`.
#[test]
fn mutation_chain_applied_in_reverse_is_caught() {
    let rules = Rules::mutated(Mutation::ChainAppliedInReverse);
    let m = crate::map_stream::ok("expr_chain", &rules);
    let ins = [("a", "00000110"), ("b", "00000011")];
    let got = crate::map_ff::run_with(&m, "clk", &[&ins], &Rules::exact());
    assert_eq!(got[0]["o_mix"], "00000010");
}

/// A type without a fixed size has no constant number of bits (20.6.2).
#[test]
fn bits_of_a_type_without_a_fixed_size_is_refused() {
    let h = run_bytes("expr_bits_dyn", &fixture("expr_bits_dyn"));
    for out in ["o_queue", "o_dyn", "o_str"] {
        assert!(is(h.err(out), &EQV0111), "{out}: {:?}", h.err(out));
    }
}

#[test]
fn a_broken_sizing_invariant_is_eqv0139() {
    let mut v: J = serde_json::from_slice(&augmented("expr_ops", &Aug::full())).unwrap();
    let v_copy = v.clone();
    let a = assignment_of(&mut v, "o_add").unwrap();
    let elem = first_node(&v_copy, "ScalarType", "logic").unwrap();
    a["right"]["type"] = serde_json::json!({
        "name": "", "kind": "PackedArrayType", "elementType": elem, "range": "[3:0]"
    });
    let h = run_bytes("expr_ops", &serde_json::to_vec(&v).unwrap());
    let d = h.err("o_add");
    assert!(is(d, &EQV0139), "{d:?}");
    assert!(!is(d, &EQV0101));
}

#[test]
fn division_by_a_variable_or_zero_is_x_for_a_zero_divisor_and_by_a_constant_is_defined() {
    let h = run("expr_taint");
    // slang types `/` and `%` four-state; the conversion of the result to a two-state type
    // passes the x of a zero divisor on.
    for (out, ins) in [
        ("d_var", vec![("ba", 100), ("bb", 0)]),
        ("m_var", vec![("ba", 100), ("bb", 0)]),
        ("d_zero", vec![("ba", 100)]),
        ("i_var", vec![("ia", 100), ("ib", 0)]),
    ] {
        h.sig(out);
        assert_eq!(h.eval(out, &ins), None, "{out}");
    }
    expect(&h, "d_var", &[("ba", 100), ("bb", 3)], 33);
    expect(&h, "d_const", &[("ba", 100)], 33);
    expect(&h, "m_const", &[("ba", 100)], 1);
    expect(&h, "i_const", &[("ia", 0xffff_fff9)], 0xffff_fffe);
}

#[test]
fn a_two_state_typed_division_is_x_for_a_zero_divisor() {
    // slang never types a division two-state, so the type is edited: `bit [7:0]` for `/`.
    let mut v: J = serde_json::from_slice(&augmented("expr_taint", &Aug::full())).unwrap();
    for lhs in ["d_var", "d_const", "d_zero"] {
        let a = assignment_of(&mut v, lhs).unwrap();
        // The BinaryOp is under the assignment conversion.
        let bin = if a["right"]["kind"] == "Conversion" {
            &mut a["right"]["operand"]
        } else {
            &mut a["right"]
        };
        assert_eq!(bin["kind"], "BinaryOp");
        bin["type"] = serde_json::json!({
            "name": "", "kind": "PackedArrayType", "range": "[7:0]",
            "elementType": {"name": "bit", "kind": "ScalarType", "isSigned": false}
        });
    }
    let h = run_bytes("expr_taint", &serde_json::to_vec(&v).unwrap());
    // A two-state result is x for a zero divisor, as a four-state one (no `EQV0140`).
    h.sig("d_var");
    h.sig("d_zero");
    assert_eq!(h.eval("d_var", &[("ba", 100), ("bb", 0)]), None);
    assert_eq!(h.eval("d_zero", &[("ba", 100)]), None);
    expect(&h, "d_var", &[("ba", 100), ("bb", 5)], 20);
    expect(&h, "d_const", &[("ba", 100)], 33);
}

const INS: &[(&str, u128)] = &[
    ("v", 0xA5),
    ("a", 0xA),
    ("b", 0x3),
    ("c", 0x1),
    ("d", 0x2),
    ("f", 1),
    ("e", 6),
];

#[test]
fn enum_values_are_their_constants() {
    let h = run("expr_const");
    expect(&h, "o_enum", INS, 5);
    expect(&h, "o_pkg", INS, 6);
    // the enum of base type int: -2 as 8 bits
    expect(&h, "o_ie", INS, 0xFE);
    // a comparison against an enum value reads the value, not the position
    expect(&h, "o_cmp", INS, 1);
    expect(&h, "o_cmp", &[("e", 5)], 0);
}

#[test]
fn constant_system_calls_are_the_values_slang_evaluated() {
    let h = run("expr_const");
    expect(&h, "o_clog2", INS, 5);
    expect(&h, "o_bits", INS, 8);
    expect(&h, "o_bitsv", INS, 4);
    expect(&h, "o_size", INS, 4);
    expect(&h, "o_high", INS, 3);
    expect(&h, "o_low", INS, 0);
}

#[test]
fn a_constant_call_without_a_value_is_eqv0157() {
    let mut v: J = serde_json::from_slice(&augmented("expr_const", &Aug::full())).unwrap();
    let a = assignment_of(&mut v, "o_clog2").unwrap();
    let call = &mut a["right"]["operand"];
    assert_eq!(call["subroutine"], "$clog2");
    call.as_object_mut().unwrap().remove("constant");
    // A constant argument would still give the value (see map_subprog): take the argument away.
    call["arguments"] = serde_json::json!([]);
    let h = run_bytes("expr_const", &serde_json::to_vec(&v).unwrap());
    let d = h.err("o_clog2");
    assert!(is(d, &EQV0157), "{d:?}");
    assert!(d[0].message.contains("$clog2"), "{d:?}");
}

#[test]
fn assignment_patterns_of_packed_targets_concatenate_their_members() {
    let h = run("expr_const");
    // '{hi: a, lo: b}, '{a, b}, and '{hi: a, default: b}
    for out in ["o_named", "o_pos", "o_def"] {
        expect(&h, out, INS, 0xA3);
    }
    // members by name, not by position
    expect(&h, "o_swap", INS, 0x3A);
    // {f, g, h}: f=1, g=a[2:0]=010, h=b=0011
    expect(&h, "o_mixed", INS, 0b1010_0011);
    // a constant pattern is its constant
    expect(&h, "o_const_def", INS, 0x55);
    // packed array of 2-bit elements, first element in the top bits
    expect(&h, "o_pa", INS, 0b10_11_01_10);
    expect(&h, "o_pa_def", INS, 0b10_10_10_10);
    expect(&h, "o_pa_rep", INS, 0b10_10_10_10);
    // two elements repeated: the elements alternate
    expect(&h, "o_pa_rep2", INS, 0b10_11_10_11);
}

#[test]
fn a_default_that_needs_a_resize_is_eqv0158() {
    let h = run("expr_const");
    let d = h.err("o_def_wide");
    assert!(is(d, &EQV0158), "{d:?}");
    assert!(d[0].message.contains("default"), "{d:?}");
}

#[test]
fn a_four_state_default_into_a_two_state_member_is_a_conversion_that_keeps_the_x() {
    let h = run("expr_const");
    h.sig("o_def_two");
    expect(&h, "o_def_two", &[("b", 6)], 0x16);
}

#[test]
fn a_pattern_slang_would_reject_is_eqv0139() {
    let mut v: J = serde_json::from_slice(&augmented("expr_const", &Aug::full())).unwrap();
    // a pattern with fewer elements than members
    let a = assignment_of(&mut v, "o_pos").unwrap();
    a["right"]["elements"].as_array_mut().unwrap().pop();
    // a member with no setter and no default
    let a = assignment_of(&mut v, "o_named").unwrap();
    a["right"]["memberSetters"].as_array_mut().unwrap().pop();
    let h = run_bytes("expr_const", &serde_json::to_vec(&v).unwrap());
    // slang never writes these forms: the file is damaged
    for out in ["o_pos", "o_named"] {
        let d = h.err(out);
        assert!(is(d, &EQV0139), "{out}: {d:?}");
    }
}

#[test]
fn a_default_applies_to_the_members_of_a_member_that_is_not_a_simple_bit_vector() {
    let h = run("expr_const");
    // '{default: v} with v = 8'hA5 over {{x, y}, z}: x and y are the low 4 bits of v, z is v
    expect(&h, "o_nest", INS, 0x55A5);
    // over logic [1:0][1:0][3:0]: each 4-bit element is the low 4 bits of v
    expect(&h, "o_arr", INS, 0x5555);
}

#[test]
fn assignment_patterns_of_unpacked_arrays_concatenate_their_elements() {
    let h = run("expr_pattern_array");
    let ins: &[(&str, u128)] = &[("v", 0xA5), ("a", 0xA), ("b", 0x3), ("c", 0x1), ("d", 0x2)];
    // the first declared element is in the top bits, for both range directions
    expect(&h, "o_asc", ins, 0xA312);
    expect(&h, "o_desc", ins, 0xA312);
    // '{default: v}: each 8-bit element is v
    expect(&h, "o_def", ins, 0xA5_A5A5);
    expect(&h, "o_zero", ins, 0);
    // each element is an up_t whose members are the low 4 bits of v
    expect(&h, "o_st", ins, 0x5555);
    expect(&h, "o_2d", ins, 0xA312);
    expect(&h, "o_rep", ins, 0xA3A3);
}

#[test]
fn a_constant_default_narrower_than_its_member_is_extended() {
    let h = run("expr_pattern_ext");
    let ins: &[(&str, u128)] = &[("a", 0xA)];
    // 'b0 into 72-bit elements: zero extension
    expect(&h, "o_zero", ins, 0);
    // -4'sd2 (4'b1110) is signed: sign extension to 16 bits
    expect(&h, "o_neg", ins, 0xFFFE_FFFE);
    // 4'hA is unsigned: zero extension
    expect(&h, "o_unsigned", ins, 0x000A_000A);
    // '1 fills every bit
    expect(&h, "o_ones", ins, 0xFFFF_FFFF);
}

#[test]
fn an_x_literal_default_that_needs_extension_and_a_variable_default_are_eqv0158() {
    let h = run("expr_pattern_ext");
    let d = h.err("o_x");
    assert!(is(d, &EQV0158), "{d:?}");
    assert!(d[0].message.contains("x or z"), "{d:?}");
    let d = h.err("o_nonconst");
    assert!(is(d, &EQV0158), "{d:?}");
    assert!(d[0].message.contains("no constant"), "{d:?}");
}

#[test]
fn a_default_that_depends_on_its_context_width_is_not_extended() {
    let h = run("expr_pattern_ext");
    // evaluated in the context of a 16-bit element these are not the extension of the 4-bit value
    for out in ["o_not", "o_negu", "o_sum", "o_ssum"] {
        let d = h.err(out);
        assert!(is(d, &EQV0158), "{out}: {d:?}");
        assert!(
            d[0].message.contains("width of its context"),
            "{out}: {d:?}"
        );
    }
}

/// Patterns of unpacked structs, and defaults over an enum and a packed union (10.9.1, 10.9.2),
/// against the table of a simulator.
#[test]
fn patterns_of_structs_and_their_defaults_match_the_simulator() {
    let rows = crate::map_stream::table("pattern_default", &Rules::exact());
    assert_eq!(rows, Ok(24));
}

/// By hand from 10.9.2 and 6.11.2: the default of the outer struct does not reach the inner one,
/// which has a setter; its low bits fill each element of the array; an x bit of a constant is 0
/// in a two-state member and stays in a four-state one. Verilator 5.048 gives a member that is an
/// unpacked struct the default as one value; 10.9.2 gives it to each member of the struct.
#[test]
fn defaults_reach_the_elements_of_a_nested_array_and_the_state_of_the_member() {
    let m = crate::map_stream::ok("pattern_nested", &Rules::exact());
    let got = crate::map_comb::run(&m, &[("a", "10")]);
    let want = [
        ("y_a0", "10"),
        ("y_a1", "01"),
        ("y_b0", "01"),
        ("y_b1", "01"),
        ("y_l", "110"),
        ("y_st", "0101101101"),
        ("y_two", "1001"),
        ("y_four", "10x1"),
    ];
    for (o, v) in want {
        assert_eq!(got[o], v, "{o}");
    }
}

#[test]
fn a_default_that_fills_an_enum_with_ones_is_eqv0158() {
    crate::map_stream::refused(
        "pattern_enum_ones",
        &sc_equiv_rtl::codes::EQV0158,
        "fills an enum with an unbased literal other than '0",
    );
}

/// A right operand of `==?` made of literals and signals, against the table of a four-state
/// simulator. Half of its rows have x bits on the left: an x there counts at a place that is no
/// wildcard, and a defined bit that differs decides first (11.4.6).
#[test]
fn a_wildcard_pattern_may_be_a_concatenation() {
    let rows = crate::map_stream::table("expr_wild", &Rules::exact());
    assert_eq!(rows, Ok(128));
}

#[test]
fn a_wildcard_pattern_that_may_be_x_is_refused() {
    crate::map_stream::refused(
        "expr_wild_x",
        &sc_equiv_rtl::codes::EQV0101,
        "right of a wildcard comparison that is not a constant and may be x",
    );
}
