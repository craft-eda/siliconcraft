//! Constant-dominated operands: the op that a constant decides is built as its value, so the
//! operands it would not read add no path and no combinational loop.

#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    reason = "test code; operands a, b and y"
)]

use craft_db::Design;
use craft_frontend::exchange::build::{ExBuilder, ModBuilder, span};
use craft_frontend::exchange::model::{BinOp, Exchange, Expr, UnaryOp, VarKind};
use craft_frontend::lower::{LowerOptions, lower};
use craft_word::{Bits, OpKind, StrId, VerifyOptions, WordIr, eval_comb, print, verify};

/// The Word IR of a lowering, its text, and the codes of its structural verifier diagnostics.
fn lowered(ex: &Exchange) -> (WordIr, String, Vec<String>) {
    let l = lower(ex, &LowerOptions::defaults(), None).unwrap_or_else(|d| panic!("{d:#?}"));
    let report = verify(
        &l.ir,
        &Design::new().dp_regions,
        &VerifyOptions::structural(0),
    );
    let codes = report
        .diags
        .iter()
        .map(|d| d.code().as_str().to_owned())
        .collect();
    let text = print(&l.ir, &Design::new());
    (l.ir, text, codes)
}

/// The number of ops `kind` (its text name) in the module `m` of `text`.
fn count(text: &str, m: &str, kind: &str) -> usize {
    let start = text.find(&format!("module \"{m}\"")).unwrap();
    let body = &text[start..];
    let end = body[1..].find("\nmodule ").map_or(body.len(), |e| e + 1);
    body[..end].matches(&format!("= {kind} ")).count()
}

/// The value of each output of the last module of `ir`, by name, with every input at the value
/// in `inputs` (by name, 0 for the others); every output must be fully defined.
fn outputs(ir: &WordIr, inputs: &[(&str, u128)]) -> Vec<(String, u128)> {
    let m = *ir.modules().last().unwrap();
    let name = |op| ir.str(StrId::new(ir.op_attr(op)[0])).to_owned();
    let mut free = Vec::new();
    for op in ir.ops_of(m) {
        if ir.op_kind(op) == OpKind::Input {
            let v = craft_word::ValueId::new(ir.op_results(op).start);
            let n = name(op);
            let x = inputs.iter().find(|i| i.0 == n).map_or(0, |i| i.1);
            let w = ir.value_width(v);
            let words: Vec<u32> = (0..w.div_ceil(32))
                .map(|k| u32::try_from((x >> (32 * k)) & 0xffff_ffff).unwrap())
                .collect();
            free.push((v, Bits::from_words(w, &words).unwrap()));
        }
    }
    let vals = eval_comb(ir, m, &free).unwrap();
    let mut out = Vec::new();
    for op in ir.ops_of(m) {
        if ir.op_kind(op) == OpKind::Output {
            let v = ir.op_args(op)[0];
            let val = &vals.iter().find(|x| x.0 == v).unwrap().1;
            assert!(val.is_known(), "{} is not defined", name(op));
            let mut x = 0u128;
            for (i, w) in val.bits.words().iter().enumerate() {
                x |= u128::from(*w) << (32 * i);
            }
            out.push((name(op), x));
        }
    }
    out
}

/// How the fifo gets its constant `ft` of `empty_o = ft & push_i`.
#[derive(Clone, Copy, Debug)]
enum Tie {
    /// A constant operand.
    Direct,
    /// `wire ft = 1'bV;`
    WireInit,
    /// `wire ft; assign ft = 1'bV;`
    Assign,
}

/// A fifo with `empty_o = ft & push_i` (`value` is the constant, `tie` how it arrives), and a
/// top that drives `push_i` from `empty_o` and an input through the instance: `w = e & a`.
fn fifo_loop(tie: Tie, value: &str) -> Exchange {
    fifo_with(|f, t1| match tie {
        Tie::Direct => f.konst(t1, value),
        Tie::WireInit => {
            let v = f.var("ft", VarKind::Wire, t1);
            let k = f.konst(t1, value);
            f.set_init(v, k);
            f.refv(v)
        }
        Tie::Assign => {
            let v = f.var("ft", VarKind::Wire, t1);
            let (l, k) = (f.refv(v), f.konst(t1, value));
            f.assign(l, k);
            f.refv(v)
        }
    })
}

/// The fifo and top of [`fifo_loop`] with the gate `ft` of `empty_o = ft & push_i` made by
/// `gate` (given the module and the 1-bit type).
fn fifo_with(gate: impl FnOnce(&mut ModBuilder<'_>, u32) -> u32) -> Exchange {
    let mut b = ExBuilder::new();
    let t1 = b.bits(1, false, false);
    let mut f = b.module("fifo");
    let push = f.input("push_i", t1);
    let empty = f.output("empty_o", t1);
    let ft = gate(&mut f, t1);
    let rp = f.refv(push);
    let and = f.binary(BinOp::And, ft, rp);
    let le = f.refv(empty);
    f.assign(le, and);
    let mf = f.done();
    let mut t = b.module("top");
    let a = t.input("a", t1);
    let y = t.output("y", t1);
    let w = t.var("w", VarKind::Wire, t1);
    let e = t.var("e", VarKind::Wire, t1);
    let (rw, re) = (t.refv(w), t.refv(e));
    t.inst("u", mf, &[Some(rw), Some(re)]);
    let (re, ra) = (t.refv(e), t.refv(a));
    let and = t.binary(BinOp::And, re, ra);
    let lw = t.refv(w);
    t.assign(lw, and);
    let (ly, rw) = (t.refv(y), t.refv(w));
    t.assign(ly, rw);
    t.done();
    b.finish(&[1])
}

#[test]
fn a_constant_zero_operand_of_an_and_adds_no_dependency() {
    for tie in [Tie::Direct, Tie::WireInit, Tie::Assign] {
        let (_, text, codes) = lowered(&fifo_loop(tie, "0"));
        assert_eq!(codes, Vec::<String>::new(), "{tie:?}\n{text}");
        assert_eq!(count(&text, "fifo", "and"), 0, "{tie:?}\n{text}");
        // The tie-off constant is left unread by the fold and is removed: only the
        // constant 0 that `empty_o` is remains.
        assert_eq!(count(&text, "fifo", "const"), 1, "{tie:?}\n{text}");
    }
}

#[test]
fn a_real_loop_through_an_instance_is_still_reported() {
    // `1 & push_i` is `push_i`: the loop push_i -> empty_o -> e -> w -> push_i is real.
    for tie in [Tie::Direct, Tie::WireInit, Tie::Assign] {
        let (_, text, codes) = lowered(&fifo_loop(tie, "1"));
        assert_eq!(codes, vec!["WRD0104".to_owned()], "{tie:?}\n{text}");
    }
}

/// A fifo-free loop: `w` is a variable of an `always_comb` with `if (c) w = e; else w = a;`,
/// `e` is the output of an instance of a module with `empty_o = push_i` that reads `w`. With
/// the constant condition 0 the arm that reads `e` is dead.
fn comb_if_loop(cond: &str, tie: bool) -> Exchange {
    let mut b = ExBuilder::new();
    let t1 = b.bits(1, false, false);
    let mut f = b.module("buf");
    let push = f.input("push_i", t1);
    let empty = f.output("empty_o", t1);
    let (le, rp) = (f.refv(empty), f.refv(push));
    f.assign(le, rp);
    let mf = f.done();
    let mut t = b.module("top");
    let a = t.input("a", t1);
    let y = t.output("y", t1);
    let w = t.var("w", VarKind::Variable, t1);
    let e = t.var("e", VarKind::Wire, t1);
    let (rw, re) = (t.refv(w), t.refv(e));
    t.inst("u", mf, &[Some(rw), Some(re)]);
    let c = if tie {
        // `wire c; assign c = 1'bV;`: a placeholder until the module is resolved.
        let v = t.var("c", VarKind::Wire, t1);
        let (l, k) = (t.refv(v), t.konst(t1, cond));
        t.assign(l, k);
        t.refv(v)
    } else {
        t.konst(t1, cond)
    };
    let (lw, re) = (t.refv(w), t.refv(e));
    let then_ = t.stmt_assign(lw, re, false);
    let (lw, ra) = (t.refv(w), t.refv(a));
    let else_ = t.stmt_assign(lw, ra, false);
    let body = t.stmt_if(c, then_, Some(else_));
    t.proc_comb(body);
    let (ly, rw) = (t.refv(y), t.refv(w));
    t.assign(ly, rw);
    t.done();
    b.finish(&[1])
}

#[test]
fn a_constant_condition_of_an_if_in_always_comb_leaves_the_dead_arm_out() {
    for tie in [false, true] {
        let (ir, text, codes) = lowered(&comb_if_loop("0", tie));
        assert_eq!(codes, Vec::<String>::new(), "tie {tie}\n{text}");
        // The taken arm is the input: `y = a`.
        assert_eq!(
            outputs(&ir, &[("a", 1)]),
            [("y".to_owned(), 1)],
            "tie {tie}"
        );
        assert_eq!(
            outputs(&ir, &[("a", 0)]),
            [("y".to_owned(), 0)],
            "tie {tie}"
        );
    }
}

#[test]
fn a_constant_one_condition_takes_the_loop_arm() {
    for tie in [false, true] {
        let (_, text, codes) = lowered(&comb_if_loop("1", tie));
        assert_eq!(codes, vec!["WRD0104".to_owned()], "tie {tie}\n{text}");
    }
}

/// `y = a && b` of two inputs: nothing is constant, so the `and` stays.
#[test]
fn an_and_of_two_inputs_is_not_folded() {
    let mut b = ExBuilder::new();
    let t1 = b.bits(1, false, false);
    let mut m = b.module("g");
    let (a, c) = (m.input("a", t1), m.input("b", t1));
    let y = m.output("y", t1);
    let (ra, rc) = (m.refv(a), m.refv(c));
    let and = m.binary(BinOp::Land, ra, rc);
    let ly = m.refv(y);
    m.assign(ly, and);
    m.done();
    let (_, text, codes) = lowered(&b.finish(&[0]));
    assert!(codes.is_empty(), "{codes:?}");
    assert_eq!(count(&text, "g", "and"), 1, "{text}");
}

/// `y = 1 && a` and `z = 0 || a` keep their op (the constant is the identity); `o = 1 || a` is
/// the constant 1 and `n = !1` is a constant.
#[test]
fn only_the_deciding_constant_folds() {
    let mut b = ExBuilder::new();
    let t1 = b.bits(1, false, false);
    let mut m = b.module("g");
    let a = m.input("a", t1);
    let y = m.output("y", t1);
    let z = m.output("z", t1);
    let o = m.output("o", t1);
    let n = m.output("n", t1);
    let (c1, ra) = (m.konst(t1, "1"), m.refv(a));
    let and = m.binary(BinOp::Land, c1, ra);
    let ly = m.refv(y);
    m.assign(ly, and);
    let (c0, ra) = (m.konst(t1, "0"), m.refv(a));
    let or = m.binary(BinOp::Lor, c0, ra);
    let lz = m.refv(z);
    m.assign(lz, or);
    let (c1, ra) = (m.konst(t1, "1"), m.refv(a));
    let or1 = m.binary(BinOp::Lor, c1, ra);
    let lo = m.refv(o);
    m.assign(lo, or1);
    let c1 = m.konst(t1, "1");
    let not = m.unary(UnaryOp::Lnot, c1);
    let ln = m.refv(n);
    m.assign(ln, not);
    m.done();
    let (ir, text, codes) = lowered(&b.finish(&[0]));
    assert!(codes.is_empty(), "{codes:?}");
    assert_eq!(count(&text, "g", "and"), 1, "{text}");
    assert_eq!(count(&text, "g", "or"), 1, "{text}");
    assert_eq!(count(&text, "g", "not"), 0, "{text}");
    let want = |a: u128| {
        vec![
            ("y".to_owned(), a),
            ("z".to_owned(), a),
            ("o".to_owned(), 1),
            ("n".to_owned(), 0),
        ]
    };
    assert_eq!(outputs(&ir, &[("a", 0)]), want(0));
    assert_eq!(outputs(&ir, &[("a", 1)]), want(1));
}

/// `|4'b0000`, `|4'b0100`, `&4'b1111`, `&4'b1011`, and the same on a 40-bit constant.
#[test]
fn reductions_of_constants_fold_to_their_value() {
    let mut b = ExBuilder::new();
    let (t1, t4, t40) = (
        b.bits(1, false, false),
        b.bits(4, false, false),
        b.bits(40, false, false),
    );
    let mut m = b.module("g");
    let cases: [(&str, UnaryOp, u32, &str); 6] = [
        ("or0", UnaryOp::OrR, t4, "0"),
        ("or1", UnaryOp::OrR, t4, "4"),
        ("and1", UnaryOp::AndR, t4, "f"),
        ("and0", UnaryOp::AndR, t4, "b"),
        ("wor", UnaryOp::OrR, t40, "8000000000"),
        ("wand", UnaryOp::AndR, t40, "ffffffffff"),
    ];
    for (name, op, ty, v) in cases {
        let o = m.output(name, t1);
        let k = m.konst(ty, v);
        let r = m.unary(op, k);
        let lo = m.refv(o);
        m.assign(lo, r);
    }
    m.done();
    let (ir, text, codes) = lowered(&b.finish(&[0]));
    assert!(codes.is_empty(), "{codes:?}");
    assert_eq!(
        count(&text, "g", "or_r") + count(&text, "g", "and_r"),
        0,
        "{text}"
    );
    let got = outputs(&ir, &[]);
    let want: Vec<(String, u128)> = [
        ("or0", 0),
        ("or1", 1),
        ("and1", 1),
        ("and0", 0),
        ("wor", 1),
        ("wand", 1),
    ]
    .map(|(n, v)| (n.to_owned(), v))
    .to_vec();
    assert_eq!(got, want, "{text}");
}

/// `a & 4'h0`, `a | 4'hf` fold; `a & 4'hf` and `a | 4'h0` do not; `x & 8'h0f` and `x | 8'h0f`
/// (a constant that decides some bits only) do not.
#[test]
fn multi_bit_and_or_fold_only_for_an_all_zero_or_all_ones_constant() {
    let mut b = ExBuilder::new();
    let (t4, t8) = (b.bits(4, false, false), b.bits(8, false, false));
    let mut m = b.module("g");
    let a = m.input("a", t4);
    let x = m.input("x", t8);
    let mut outs = Vec::new();
    for (name, op, k) in [
        ("az", BinOp::And, "0"),
        ("af", BinOp::Or, "f"),
        ("aid1", BinOp::And, "f"),
        ("aid0", BinOp::Or, "0"),
    ] {
        let o = m.output(name, t4);
        let (ra, kk) = (m.refv(a), m.konst(t4, k));
        let r = m.binary(op, ra, kk);
        let lo = m.refv(o);
        m.assign(lo, r);
        outs.push(name);
    }
    for (name, op) in [("xand", BinOp::And), ("xor", BinOp::Or)] {
        let o = m.output(name, t8);
        let (rx, kk) = (m.refv(x), m.konst(t8, "f"));
        let r = m.binary(op, rx, kk);
        let lo = m.refv(o);
        m.assign(lo, r);
    }
    m.done();
    let (ir, text, codes) = lowered(&b.finish(&[0]));
    assert!(codes.is_empty(), "{codes:?}");
    // Kept: aid1, xand (and); aid0, xor (or).
    assert_eq!(count(&text, "g", "and"), 2, "{text}");
    assert_eq!(count(&text, "g", "or"), 2, "{text}");
    let got = outputs(&ir, &[("a", 0x5), ("x", 0xa5)]);
    let want: Vec<(String, u128)> = [
        ("az", 0),
        ("af", 0xf),
        ("aid1", 0x5),
        ("aid0", 0x5),
        ("xand", 0x05),
        ("xor", 0xaf),
    ]
    .map(|(n, v)| (n.to_owned(), v))
    .to_vec();
    assert_eq!(got, want, "{text}");
}

/// `~` of a constant at 5 and 33 bits keeps exactly the bits of the width.
#[test]
fn not_of_a_constant_is_masked_to_its_width() {
    let mut b = ExBuilder::new();
    let (t5, t33) = (b.bits(5, false, false), b.bits(33, false, false));
    let mut m = b.module("g");
    for (name, ty, v) in [("n5", t5, "5"), ("n33", t33, "100000001")] {
        let o = m.output(name, ty);
        let k = m.konst(ty, v);
        let r = m.unary(UnaryOp::Not, k);
        let lo = m.refv(o);
        m.assign(lo, r);
    }
    m.done();
    let (ir, text, codes) = lowered(&b.finish(&[0]));
    assert!(codes.is_empty(), "{codes:?}");
    assert_eq!(count(&text, "g", "not"), 0, "{text}");
    let got = outputs(&ir, &[]);
    let want = vec![("n5".to_owned(), 0x1a), ("n33".to_owned(), 0x0_ffff_fffe)];
    assert_eq!(got, want, "{text}");
}

/// Folds that chain after the placeholders resolve: `y = (t1 | x) & t0` and
/// `z = t0 & (t1 | x)` with the tie-offs `t0 = 0` and `t1 = 1`. The inner `or` and the outer
/// `and` both fold, in either order, and a killed op is no operand to rewrite.
#[test]
fn chained_tie_off_folds_in_any_order() {
    let mut b = ExBuilder::new();
    let t1 = b.bits(1, false, false);
    let mut m = b.module("g");
    let x = m.input("x", t1);
    let y = m.output("y", t1);
    let z = m.output("z", t1);
    let mut vars = Vec::new();
    for (name, v) in [("t0", "0"), ("t1", "1")] {
        let var = m.var(name, VarKind::Wire, t1);
        let (l, k) = (m.refv(var), m.konst(t1, v));
        m.assign(l, k);
        vars.push(var);
    }
    let (v0, v1) = (vars[0], vars[1]);
    let (r1, rx) = (m.refv(v1), m.refv(x));
    let or = m.binary(BinOp::Or, r1, rx);
    let r0 = m.refv(v0);
    let and = m.binary(BinOp::And, or, r0);
    let ly = m.refv(y);
    m.assign(ly, and);
    let (r1, rx) = (m.refv(v1), m.refv(x));
    let or = m.binary(BinOp::Or, r1, rx);
    let r0 = m.refv(v0);
    let and = m.binary(BinOp::And, r0, or);
    let lz = m.refv(z);
    m.assign(lz, and);
    m.done();
    let (ir, text, codes) = lowered(&b.finish(&[0]));
    assert!(codes.is_empty(), "{codes:?}\n{text}");
    assert_eq!(
        count(&text, "g", "and") + count(&text, "g", "or"),
        0,
        "{text}"
    );
    for x in [0, 1] {
        assert_eq!(
            outputs(&ir, &[("x", x)]),
            [("y".to_owned(), 0), ("z".to_owned(), 0)]
        );
    }
}

/// `wire s; assign s = 1'b1; assign x = s ? x : a; assign y = x;` and a cycle of two
/// multiplexers with tied selects: the taken arm is the result itself, a real loop.
#[test]
fn a_mux_that_takes_its_own_result_is_a_loop_not_a_failure() {
    let build = |two: bool| {
        let mut b = ExBuilder::new();
        let t1 = b.bits(1, false, false);
        let mut m = b.module("g");
        let a = m.input("a", t1);
        let bb = m.input("b", t1);
        let y = m.output("y", t1);
        let mut tied = Vec::new();
        for n in ["s", "s2"] {
            let v = m.var(n, VarKind::Wire, t1);
            let (l, k) = (m.refv(v), m.konst(t1, "1"));
            m.assign(l, k);
            tied.push(v);
        }
        let x = m.var("x", VarKind::Wire, t1);
        let z = m.var("z", VarKind::Wire, t1);
        let (rs, rx, ra) = (m.refv(tied[0]), m.refv(if two { z } else { x }), m.refv(a));
        let c = m.cond(rs, rx, ra);
        let lx = m.refv(x);
        m.assign(lx, c);
        if two {
            let (rs, rx, rb) = (m.refv(tied[1]), m.refv(x), m.refv(bb));
            let c = m.cond(rs, rx, rb);
            let lz = m.refv(z);
            m.assign(lz, c);
        } else {
            let (lz, rb) = (m.refv(z), m.refv(bb));
            m.assign(lz, rb);
        }
        let (ly, rx) = (m.refv(y), m.refv(x));
        m.assign(ly, rx);
        m.done();
        b.finish(&[0])
    };
    for two in [false, true] {
        let (_, text, codes) = lowered(&build(two));
        assert_eq!(codes, vec!["WRD0104".to_owned()], "two {two}\n{text}");
    }
}

/// A partial read of a tied vector, also one joined of two tied halves, is a slice of a
/// constant after resolve and folds with it. The constant is `4'b0110` (`hi = 2'b01`,
/// `lo = 2'b10`), so a wrong slice offset or a reversed concat reads another bit: a bit that
/// is 0 decides the `and` (no loop, no `and`), a bit that is 1 does not (the loop is real).
#[test]
fn a_partial_read_of_a_tied_vector_folds() {
    for concat in [false, true] {
        for bit in 0..4u32 {
            let ex = fifo_with(|f, t1| {
                let t4 = f.bits(4, false, false);
                let t2 = f.bits(2, false, false);
                let cfg = f.var("cfg", VarKind::Wire, t4);
                if concat {
                    // Two tied halves joined: `cfg = {hi, lo}`.
                    let hi = f.var("hi", VarKind::Wire, t2);
                    let lo = f.var("lo", VarKind::Wire, t2);
                    for (v, k) in [(hi, "1"), (lo, "2")] {
                        let (l, k) = (f.refv(v), f.konst(t2, k));
                        f.assign(l, k);
                    }
                    let (rh, rl) = (f.refv(hi), f.refv(lo));
                    let cat = f.expr(Expr::Concat {
                        items: vec![rh, rl],
                        ty: t4,
                        span: span(),
                    });
                    let l = f.refv(cfg);
                    f.assign(l, cat);
                } else {
                    let (l, k) = (f.refv(cfg), f.konst(t4, "6"));
                    f.assign(l, k);
                }
                let base = f.refv(cfg);
                f.expr(Expr::Member {
                    base,
                    lo: bit,
                    width: 1,
                    ty: t1,
                    span: span(),
                })
            });
            let (_, text, codes) = lowered(&ex);
            let set = (0b0110 >> bit) & 1 == 1;
            let what = format!("concat {concat}, bit {bit}\n{text}");
            if set {
                // A one is the identity of the `and`: the loop is real.
                assert_eq!(codes, vec!["WRD0104".to_owned()], "{what}");
            } else {
                assert_eq!(codes, Vec::<String>::new(), "{what}");
                assert_eq!(count(&text, "fifo", "and"), 0, "{what}");
            }
        }
    }
}

/// The scoreboard shape of a core: `always_comb begin w = THEN; if (e) w = ELSE; end`
/// (`THEN` and `ELSE` constants), `assign v = a & ~w;` and `assign e = v & b;`, so `e` reads
/// `w` through `v` and `w` reads `e` as the select of a mux.
fn guarded_write(then_: &str, else_: &str) -> Exchange {
    let mut b = ExBuilder::new();
    let t1 = b.bits(1, false, false);
    let mut m = b.module("core");
    let a = m.input("a", t1);
    let bb = m.input("b", t1);
    let y = m.output("y", t1);
    let w = m.var("w", VarKind::Variable, t1);
    let v = m.var("v", VarKind::Wire, t1);
    let e = m.var("e", VarKind::Wire, t1);
    // An arm `c` reads the input `c`; any other is a constant.
    let c = m.input("c", t1);
    let arm = |m: &mut ModBuilder<'_>, s: &str| if s == "c" { m.refv(c) } else { m.konst(t1, s) };
    let (lw, k) = (m.refv(w), arm(&mut m, then_));
    let first = m.stmt_assign(lw, k, false);
    let (lw, k) = (m.refv(w), arm(&mut m, else_));
    let second = m.stmt_assign(lw, k, false);
    let re = m.refv(e);
    let guarded = m.stmt_if(re, second, None);
    let body = m.stmt_block(&[first, guarded]);
    m.proc_comb(body);
    let (ra, rw) = (m.refv(a), m.refv(w));
    let nw = m.unary(UnaryOp::Not, rw);
    let and = m.binary(BinOp::And, ra, nw);
    let lv = m.refv(v);
    m.assign(lv, and);
    let (rv, rb) = (m.refv(v), m.refv(bb));
    let and = m.binary(BinOp::And, rv, rb);
    let le = m.refv(e);
    m.assign(le, and);
    let (ly, re) = (m.refv(y), m.refv(e));
    m.assign(ly, re);
    m.done();
    b.finish(&[0])
}

#[test]
fn a_write_guarded_by_a_loop_net_that_stores_the_same_constant_is_no_loop() {
    for k in ["0", "1"] {
        let (ir, text, codes) = lowered(&guarded_write(k, k));
        assert_eq!(codes, Vec::<String>::new(), "{k}\n{text}");
        assert_eq!(count(&text, "core", "mux"), 0, "{k}\n{text}");
        // `w` is the constant `k`: `y = a & !k & b`.
        let want = |a: u128, b: u128| u128::from(k == "0" && a == 1 && b == 1);
        for (a, b) in [(0, 0), (0, 1), (1, 0), (1, 1)] {
            assert_eq!(
                outputs(&ir, &[("a", a), ("b", b)]),
                [("y".to_owned(), want(a, b))],
                "{k} a {a} b {b}"
            );
        }
    }
}

#[test]
fn a_write_guarded_by_a_loop_net_that_stores_the_same_value_is_no_loop() {
    let (ir, text, codes) = lowered(&guarded_write("c", "c"));
    assert_eq!(codes, Vec::<String>::new(), "{text}");
    assert_eq!(count(&text, "core", "mux"), 0, "{text}");
    // `w = c`: `y = a & !c & b`.
    for (a, b, c) in [(1, 1, 0), (1, 1, 1), (0, 1, 0), (1, 0, 0)] {
        assert_eq!(
            outputs(&ir, &[("a", a), ("b", b), ("c", c)]),
            [("y".to_owned(), a & b & (1 - c))],
            "a {a} b {b} c {c}"
        );
    }
}

/// A request register whose low field is rewritten under a valid that depends on its high
/// field:
///
/// ```text
/// always_comb begin r = d; if (valid) r[1:0] = ~d[1:0]; end   // (`hi_too`: r[3:0])
/// assign stall = (r[3:2] == 2'b01) & x;
/// assign valid = x & ~stall;
/// assign y = valid;
/// ```
///
/// The merge of the `if` is one `mux` on `valid` over the whole of `r`; with `hi_too` false
/// the high field has the same bits in both arms, so no bit of it depends on `valid`.
fn merged_field(hi_too: bool) -> Exchange {
    use craft_frontend::exchange::model::Expr;
    let mut b = ExBuilder::new();
    let (t1, t2, t4) = (
        b.bits(1, false, false),
        b.bits(2, false, false),
        b.bits(4, false, false),
    );
    let mut m = b.module("core");
    let d = m.input("d", t4);
    let x = m.input("x", t1);
    let y = m.output("y", t1);
    let r = m.var("r", VarKind::Variable, t4);
    let stall = m.var("stall", VarKind::Wire, t1);
    let valid = m.var("valid", VarKind::Wire, t1);
    let member = |m: &mut ModBuilder<'_>, base: u32, lo: u32, width: u32, ty: u32| {
        m.expr(Expr::Member {
            base,
            lo,
            width,
            ty,
            span: span(),
        })
    };
    let (lr, rd) = (m.refv(r), m.refv(d));
    let first = m.stmt_assign(lr, rd, false);
    let (width, ty) = if hi_too { (4, t4) } else { (2, t2) };
    let (lr, rd) = (m.refv(r), m.refv(d));
    let lhs = member(&mut m, lr, 0, width, ty);
    let src = member(&mut m, rd, 0, width, ty);
    let inv = m.unary(UnaryOp::Not, src);
    let write = m.stmt_assign(lhs, inv, false);
    let rv = m.refv(valid);
    let guarded = m.stmt_if(rv, write, None);
    let body = m.stmt_block(&[first, guarded]);
    m.proc_comb(body);
    let rr = m.refv(r);
    let hi = member(&mut m, rr, 2, 2, t2);
    let one = m.konst(t2, "1");
    let is_one = m.binary(BinOp::Eq, hi, one);
    let rx = m.refv(x);
    let both = m.binary(BinOp::And, is_one, rx);
    let ls = m.refv(stall);
    m.assign(ls, both);
    let (rx, rs) = (m.refv(x), m.refv(stall));
    let ns = m.unary(UnaryOp::Not, rs);
    let v = m.binary(BinOp::And, rx, ns);
    let lv = m.refv(valid);
    m.assign(lv, v);
    let (ly, rv) = (m.refv(y), m.refv(valid));
    m.assign(ly, rv);
    m.done();
    b.finish(&[0])
}

#[test]
fn a_field_that_a_guarded_write_leaves_alone_does_not_depend_on_the_guard() {
    let (ir, text, codes) = lowered(&merged_field(false));
    assert_eq!(codes, Vec::<String>::new(), "{text}");
    // `r[3:2] = d[3:2]`, so `y = x & !(d[3:2] == 1)`.
    for d in 0..16u128 {
        for x in 0..2u128 {
            let want = u128::from(x == 1 && (d >> 2) & 3 != 1);
            assert_eq!(
                outputs(&ir, &[("d", d), ("x", x)]),
                [("y".to_owned(), want)],
                "d {d} x {x}\n{text}"
            );
        }
    }
}

#[test]
fn a_field_that_a_guarded_write_changes_and_the_guard_reads_is_a_loop() {
    let (_, text, codes) = lowered(&merged_field(true));
    assert_eq!(codes, vec!["WRD0104".to_owned()], "{text}");
}

#[test]
fn a_write_guarded_by_a_loop_net_that_stores_another_constant_is_a_loop() {
    for (t, f) in [("0", "1"), ("1", "0"), ("c", "0"), ("0", "c")] {
        let (_, text, codes) = lowered(&guarded_write(t, f));
        assert_eq!(codes, vec!["WRD0104".to_owned()], "{t} {f}\n{text}");
    }
}

/// `assign x = s ? x : y;` (two bits, a real loop through the data operand of a mux),
/// `assign z = (z << 1) | x;` (a cycle of width only) and `assign o = z;`.
fn loop_in_data() -> Exchange {
    let mut b = ExBuilder::new();
    let (t1, t2) = (b.bits(1, false, false), b.bits(2, false, false));
    let mut m = b.module("core");
    let s = m.input("s", t1);
    let y = m.input("y", t2);
    let o = m.output("o", t2);
    let x = m.var("x", VarKind::Wire, t2);
    let z = m.var("z", VarKind::Wire, t2);
    let (rs, rx, ry) = (m.refv(s), m.refv(x), m.refv(y));
    let c = m.cond(rs, rx, ry);
    let lx = m.refv(x);
    m.assign(lx, c);
    let rz = m.refv(z);
    let one = m.konst(t2, "1");
    let sh = m.binary(BinOp::Shl, rz, one);
    let rx = m.refv(x);
    let or = m.binary(BinOp::Or, sh, rx);
    let lz = m.refv(z);
    m.assign(lz, or);
    let (lo, rz) = (m.refv(o), m.refv(z));
    m.assign(lo, rz);
    m.done();
    b.finish(&[0])
}

/// A bit that depends on itself through the data operand of a mux, a slice and a concat ends
/// the walk that looks for equal data bits, and the loop stays: the lowering finishes (a
/// thread that is given 30 seconds, so a walk that does not end fails the test instead of
/// hanging it) and the verifier reports it.
#[test]
fn a_real_loop_through_a_mux_data_operand_ends_and_is_reported() {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::Builder::new()
        .name("data-loop".to_owned())
        .spawn(move || {
            let ex = loop_in_data();
            let _ = tx.send(lowered(&ex).2);
        })
        .expect("the thread starts");
    match rx.recv_timeout(std::time::Duration::from_secs(30)) {
        Ok(codes) => assert_eq!(codes, vec!["WRD0104".to_owned()]),
        Err(e) => panic!("the lowering did not end: {e}"),
    }
}
