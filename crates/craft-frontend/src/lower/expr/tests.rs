//! Tests of the expression lowering.
//!
//! Each test lowers one assignment to an output port with the harness of `lower/eval.rs`,
//! then checks the Word IR text or evaluates the module with the test interpreter. The
//! arithmetic, compare and shift rows are evaluated exhaustively at small widths.

#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss,
    clippy::many_single_char_names,
    clippy::too_many_lines,
    clippy::type_complexity,
    reason = "test arithmetic on small widths, with operands a, b and c"
)]

use craft_api::diag::Diagnostic;
use craft_word::{OpKind, Pred};

use super::super::eval::{Built, Dc, OPTS, build, eval, signed};
use super::pow_collapse_bit;
use crate::codes::{CALL_ARGS, RTL0201, RTL0213, RTL0223, RTL0224, RTL0225, RTL0302, SYS_NAME};
use crate::exchange::build::{ExBuilder, ModBuilder, span};
use crate::exchange::model::{BinOp, ConvKind, Exchange, Expr, InsideItem, PartDir, Span, UnaryOp};

/// A type as `(width, signed, four_state)`.
type Ty = (u32, bool, bool);

const U1: Ty = (1, false, false);

/// A one-bit 4-state result type.
const U1_4: Ty = (1, false, true);

impl ModBuilder<'_> {
    /// The type of the variable `var`, for tests.
    fn expr_ty_of_input(&mut self, var: u32) -> u32 {
        let r = self.refv(var);
        self.ty_of(r)
    }
}

/// An exchange with module `t`: the inputs `ins`, an output `y` of type `out`, and
/// `assign y = f(...)`. `f` gets the variables of the inputs and the type index of `y`, and
/// returns the right side.
fn one_out(
    ins: &[(&str, Ty)],
    out: Ty,
    f: impl FnOnce(&mut ModBuilder<'_>, &[u32], u32) -> u32,
) -> Exchange {
    let mut b = ExBuilder::new();
    let in_tys: Vec<u32> = ins.iter().map(|(_, t)| b.bits(t.0, t.1, t.2)).collect();
    let out_ty = b.bits(out.0, out.1, out.2);
    let mut m = b.module("t");
    let vars: Vec<u32> = ins
        .iter()
        .zip(&in_tys)
        .map(|((n, _), t)| m.input(n, *t))
        .collect();
    let y = m.output("y", out_ty);
    let e = f(&mut m, &vars, out_ty);
    let ry = m.refv(y);
    m.assign(ry, e);
    m.done();
    b.finish(&[0])
}

fn bin(m: &mut ModBuilder<'_>, op: BinOp, a: u32, b: u32, ty: u32) -> u32 {
    m.expr(Expr::Binary {
        op,
        a,
        b,
        ty,
        span: span(),
    })
}

fn un(m: &mut ModBuilder<'_>, op: UnaryOp, a: u32, ty: u32) -> u32 {
    m.expr(Expr::Unary {
        op,
        a,
        ty,
        span: span(),
    })
}

/// `y = a <op> b` with the given operand and result types.
fn binary(op: BinOp, a: Ty, b: Ty, y: Ty) -> Exchange {
    one_out(&[("a", a), ("b", b)], y, |m, v, ty| {
        let (ra, rb) = (m.refv(v[0]), m.refv(v[1]));
        bin(m, op, ra, rb, ty)
    })
}

fn lower_ok(ex: &Exchange) -> Built {
    build(ex, 0).unwrap_or_else(|d| panic!("lowering failed: {d:?}"))
}

fn lower_err(ex: &Exchange) -> Vec<Diagnostic> {
    match build(ex, 0) {
        Ok(b) => panic!("lowering worked:\n{}", b.text()),
        Err(d) => d,
    }
}

fn one_err(ex: &Exchange) -> Diagnostic {
    let mut d = lower_err(ex);
    assert_eq!(d.len(), 1, "{d:?}");
    d.remove(0)
}

fn run(b: &Built, ins: &[(&str, u128)], dc: Dc) -> u128 {
    eval(b, ins, dc)["y"]
}

fn m4(v: i128) -> u128 {
    (v as u128) & 0xf
}

#[test]
fn x_literal_bits_are_undef() {
    let ex = one_out(&[], (4, false, true), |m, _, ty| {
        m.xconst(ty, "8", "5", "0")
    });
    let b = lower_ok(&ex);
    assert_eq!(
        b.text(),
        "sc.word 1\nmodule \"t\" {\n  %0 = const 0x1 : i1 loc \"test.sv\" 0..0\n  %1 = undef : i1 loc \"test.sv\" 0..0\n  %2 = const 0x0 : i1 loc \"test.sv\" 0..0\n  %3 = undef : i1 loc \"test.sv\" 0..0\n  %4 = concat %0, %1, %2, %3 : i4 loc \"test.sv\" 0..0\n  output \"y\" %4\n}\n"
    );
    // Runs of x bits are one undef, runs of known bits one constant.
    let ex = one_out(&[], (8, false, true), |m, _, ty| {
        m.xconst(ty, "a0", "c", "0")
    });
    let b = lower_ok(&ex);
    assert_eq!(
        b.text(),
        "sc.word 1\nmodule \"t\" {\n  %0 = const 0xa : i4 loc \"test.sv\" 0..0\n  %1 = undef : i2 loc \"test.sv\" 0..0\n  %2 = const 0x0 : i2 loc \"test.sv\" 0..0\n  %3 = concat %0, %1, %2 : i8 loc \"test.sv\" 0..0\n  output \"y\" %3\n}\n"
    );
    // A literal without x bits is one constant, also across words.
    let ex = one_out(&[], (70, false, false), |m, _, ty| {
        m.konst(ty, "2000000000000000ff")
    });
    let b = lower_ok(&ex);
    assert_eq!(b.count(OpKind::Const), 1);
    assert_eq!(b.count(OpKind::Concat), 0);
    // An x run across the word boundary stays one undef.
    let ex = one_out(&[], (70, false, true), |m, _, ty| {
        m.xconst(ty, "0", "3ffffffffffffff000", "0")
    });
    let b = lower_ok(&ex);
    assert_eq!(
        b.text(),
        "sc.word 1\nmodule \"t\" {\n  %0 = undef : i58 loc \"test.sv\" 0..0\n  %1 = const 0x0 : i12 loc \"test.sv\" 0..0\n  %2 = concat %0, %1 : i70 loc \"test.sv\" 0..0\n  output \"y\" %2\n}\n"
    );
}

#[test]
fn z_literal_is_rtl0201() {
    let ex = one_out(&[], (4, false, true), |m, _, ty| {
        m.xconst(ty, "0", "0", "6")
    });
    let d = one_err(&ex);
    assert_eq!(d.code(), RTL0201);
    assert_eq!(
        d.message,
        "a constant has z bits (mask 0x6) outside a tri-state driver"
    );
    // Both masks present: z is still an error.
    let ex = one_out(&[], (4, false, true), |m, _, ty| {
        m.xconst(ty, "0", "1", "8")
    });
    assert_eq!(one_err(&ex).code(), RTL0201);
}

fn div_ref(op: BinOp, a: u128, b: u128, signed_op: bool) -> u128 {
    if signed_op {
        let (x, y) = (signed(a, 4), signed(b, 4));
        m4(if op == BinOp::Div {
            x.wrapping_div(y)
        } else {
            x.wrapping_rem(y)
        })
    } else if op == BinOp::Div {
        a / b
    } else {
        a % b
    }
}

#[test]
fn signed_div_is_divs() {
    for (op, kind) in [(BinOp::Div, OpKind::DivS), (BinOp::Mod, OpKind::ModS)] {
        let b = lower_ok(&binary(
            op,
            (4, true, false),
            (4, true, false),
            (4, true, false),
        ));
        assert_eq!(b.count(kind), 1, "{}", b.text());
        assert_eq!(b.count(OpKind::DivU) + b.count(OpKind::ModU), 0);
        for x in 0..16 {
            for y in 1..16 {
                assert_eq!(
                    run(&b, &[("a", x), ("b", y)], Dc::Zero),
                    div_ref(op, x, y, true),
                    "{op:?} {x} {y}"
                );
            }
        }
    }
}

#[test]
fn mixed_sign_div_is_divu() {
    for (sa, sb) in [(true, false), (false, true), (false, false)] {
        for (op, kind) in [(BinOp::Div, OpKind::DivU), (BinOp::Mod, OpKind::ModU)] {
            let b = lower_ok(&binary(
                op,
                (4, sa, false),
                (4, sb, false),
                (4, false, false),
            ));
            assert_eq!(b.count(kind), 1, "{sa} {sb}: {}", b.text());
            assert_eq!(b.count(OpKind::DivS) + b.count(OpKind::ModS), 0);
            for x in 0..16 {
                for y in 1..16 {
                    assert_eq!(
                        run(&b, &[("a", x), ("b", y)], Dc::Zero),
                        div_ref(op, x, y, false)
                    );
                }
            }
        }
    }
}

#[test]
fn div_by_zero_by_type() {
    for op in [BinOp::Div, BinOp::Mod] {
        // A 2-state result is 0, whatever an undef would pick.
        let two = lower_ok(&binary(
            op,
            (4, false, false),
            (4, false, false),
            (4, false, false),
        ));
        assert_eq!(two.count(OpKind::Mux), 1, "{}", two.text());
        assert_eq!(two.count(OpKind::Undef), 0);
        for x in 0..16 {
            for dc in [Dc::Zero, Dc::Ones] {
                assert_eq!(run(&two, &[("a", x), ("b", 0)], dc), 0);
            }
        }
        // A 4-state result is the undef of the op.
        let four = lower_ok(&binary(
            op,
            (4, false, true),
            (4, false, true),
            (4, false, true),
        ));
        assert_eq!(four.count(OpKind::Mux), 0, "{}", four.text());
        assert_eq!(run(&four, &[("a", 5), ("b", 0)], Dc::Zero), 0);
        assert_eq!(run(&four, &[("a", 5), ("b", 0)], Dc::Ones), 15);
        // The mux of the 2-state form leaves other divisors alone.
        for x in 0..16 {
            for y in 1..16 {
                assert_eq!(
                    run(&two, &[("a", x), ("b", y)], Dc::Zero),
                    div_ref(op, x, y, false)
                );
            }
        }
    }
}

/// The harness reads values through `craft_word::eval_comb`: a don't-care bit is a care bit of 0
/// that reaches the output through `not`, and the harness reads it as `Dc` only there. An
/// interpreter that picked the value at the `divu` would give `!0` for `Dc::Zero`.
#[test]
fn frontend_harness_uses_sc_word_eval() {
    let ty = (4, false, true);
    let ex = one_out(&[("a", ty), ("b", ty)], ty, |m, v, t| {
        let (ra, rb) = (m.refv(v[0]), m.refv(v[1]));
        let q = bin(m, BinOp::Div, ra, rb, t);
        un(m, UnaryOp::Not, q, t)
    });
    let b = lower_ok(&ex);
    assert_eq!(b.count(OpKind::DivU), 1, "{}", b.text());
    assert_eq!(run(&b, &[("a", 5), ("b", 0)], Dc::Zero), 0);
    assert_eq!(run(&b, &[("a", 5), ("b", 0)], Dc::Ones), 15);
    assert_eq!(run(&b, &[("a", 5), ("b", 2)], Dc::Ones), 13);
    // The output of the oracle itself carries no care bit.
    let ins: Vec<(craft_word::ValueId, craft_word::Bits)> =
        b.ir.ops_of(b.m)
            .into_iter()
            .filter(|o| b.ir.op_kind(*o) == OpKind::Input)
            .map(|o| {
                let v = craft_word::ValueId::new(b.ir.op_results(o).start);
                let name = b.ir.str(craft_word::StrId::new(b.ir.op_attr(o)[0]));
                let x = if name == "a" { 5 } else { 0 };
                (v, craft_word::Bits::from_u64(4, x).unwrap())
            })
            .collect();
    let vals = craft_word::eval_comb(&b.ir, b.m, &ins).unwrap();
    let not = b.ops(OpKind::Not)[0];
    let y = craft_word::ValueId::new(b.ir.op_results(not).start);
    let got = &vals.iter().find(|(v, _)| *v == y).unwrap().1;
    assert_eq!(got.care, craft_word::Bits::zero(4));
}

#[test]
fn time_type_is_64_bit() {
    // `time` is an unsigned 4-state integral type of 64 bits (IEEE 1800-2023 6.11, Table
    // 6-8).
    let row = crate::lookup("type", "time").unwrap();
    assert!(row.note.contains("64-bit unsigned 4-state"), "{}", row.note);
    // An x literal of type `time` lowers its x bits to undef.
    let lit = |four: bool| {
        one_out(&[], (64, false, four), |m, _, ty| {
            m.xconst(ty, "ff00", "ff", "0")
        })
    };
    let b = lower_ok(&lit(true));
    assert_eq!(b.count(OpKind::Undef), 1, "{}", b.text());
    assert_eq!(b.count(OpKind::Concat), 1);
    assert!(b.text().contains("undef : i8"), "{}", b.text());
    assert_eq!(run(&b, &[], Dc::Zero), 0xff00);
    assert_eq!(run(&b, &[], Dc::Ones), 0xffff);
    // The state flag decides: the same literal in a 2-state type has its x bits at 0.
    let b = lower_ok(&lit(false));
    assert_eq!(b.count(OpKind::Undef), 0, "{}", b.text());
    assert_eq!(run(&b, &[], Dc::Ones), 0xff00);
    // A division by zero of `time` values is an undef, without the 2-state mux.
    let b = lower_ok(&binary(
        BinOp::Div,
        (64, false, true),
        (64, false, true),
        (64, false, true),
    ));
    assert!(b.text().contains(": i64"), "{}", b.text());
    let big = 0xdead_beef_0000_0001u128;
    assert_eq!(run(&b, &[("a", big), ("b", 2)], Dc::Zero), big / 2);
    assert_eq!(
        run(&b, &[("a", big), ("b", 0)], Dc::Ones),
        u128::from(u64::MAX)
    );
    assert_eq!(b.count(OpKind::Mux), 0);
    let b = lower_ok(&binary(
        BinOp::Add,
        (64, false, true),
        (64, false, true),
        (64, false, true),
    ));
    assert_eq!(
        run(&b, &[("a", u128::from(u64::MAX)), ("b", 2)], Dc::Zero),
        1
    );
}

fn cmp_ref(op: BinOp, x: u128, y: u128, sgn: bool) -> bool {
    let (sx, sy) = (signed(x, 4), signed(y, 4));
    match (op, sgn) {
        (BinOp::Eq, _) => x == y,
        (BinOp::Ne, _) => x != y,
        (BinOp::Lt, true) => sx < sy,
        (BinOp::Le, true) => sx <= sy,
        (BinOp::Gt, true) => sx > sy,
        (BinOp::Ge, true) => sx >= sy,
        (BinOp::Lt, false) => x < y,
        (BinOp::Le, false) => x <= y,
        (BinOp::Gt, false) => x > y,
        (BinOp::Ge, false) => x >= y,
        _ => unreachable!(),
    }
}

#[test]
fn signed_compare_predicates() {
    let mut seen = std::collections::BTreeSet::new();
    for op in [
        BinOp::Eq,
        BinOp::Ne,
        BinOp::Lt,
        BinOp::Le,
        BinOp::Gt,
        BinOp::Ge,
    ] {
        for (sa, sb) in [(false, false), (true, true), (true, false), (false, true)] {
            let b = lower_ok(&binary(op, (4, sa, false), (4, sb, false), U1));
            let cmps = b.ops(OpKind::Icmp);
            assert_eq!(cmps.len(), 1);
            let pred = Pred::from_code(b.ir.op_attr(cmps[0])[0]).unwrap();
            let both = sa && sb;
            let want = match (op, both) {
                (BinOp::Eq, _) => Pred::Eq,
                (BinOp::Ne, _) => Pred::Ne,
                (BinOp::Lt, true) => Pred::Slt,
                (BinOp::Le, true) => Pred::Sle,
                (BinOp::Gt, true) => Pred::Sgt,
                (BinOp::Ge, true) => Pred::Sge,
                (BinOp::Lt, false) => Pred::Ult,
                (BinOp::Le, false) => Pred::Ule,
                (BinOp::Gt, false) => Pred::Ugt,
                (BinOp::Ge, false) => Pred::Uge,
                _ => unreachable!(),
            };
            assert_eq!(pred, want, "{op:?} {sa} {sb}");
            seen.insert(pred.code());
            for x in 0..16 {
                for y in 0..16 {
                    assert_eq!(
                        run(&b, &[("a", x), ("b", y)], Dc::Zero),
                        u128::from(cmp_ref(op, x, y, both)),
                        "{op:?} {sa} {sb} {x} {y}"
                    );
                }
            }
        }
    }
    assert_eq!(seen.len(), 10, "every predicate is used");
}

/// The bit type that `bit y = ...` converts to.
const BIT: Ty = (1, false, false);

/// `y = <op>(a, k)` or `(k, a)` for a four-state `a` and a constant `k` with x and z masks,
/// typed as slang types it: four-state operands and a four-state one-bit result.
fn with_x_const(op: BinOp, k_first: bool, x: &'static str, z: &'static str) -> Exchange {
    one_out(&[("a", (4, false, true))], U1_4, |m, v, ty| {
        let ra = m.refv(v[0]);
        let t = m.bits(4, false, true);
        let k = m.xconst(t, "8", x, z);
        if k_first {
            bin(m, op, k, ra, ty)
        } else {
            bin(m, op, ra, k, ty)
        }
    })
}

#[test]
fn compare_with_x_const() {
    // A relational compare with an x or z bit is x: an undef, and no compare is lowered.
    for op in [BinOp::Lt, BinOp::Le, BinOp::Gt, BinOp::Ge] {
        for (x, z) in [("1", "0"), ("0", "4")] {
            for k_first in [false, true] {
                let b = lower_ok(&with_x_const(op, k_first, x, z));
                assert_eq!(b.count(OpKind::Icmp), 0, "{op:?}: {}", b.text());
                assert_eq!(b.count(OpKind::Undef), 1);
                assert_eq!(run(&b, &[("a", 3)], Dc::Zero), 0);
                assert_eq!(run(&b, &[("a", 3)], Dc::Ones), 1);
            }
        }
    }
    // Slang gives the result of a compare of four-state operands a four-state type; a
    // `bit` target converts it afterwards, and the undef stays (with a note).
    let ex = one_out(&[("a", (4, false, true))], BIT, |m, v, ty| {
        let ra = m.refv(v[0]);
        let t = m.bits(4, false, true);
        let k = m.xconst(t, "0", "1", "0");
        let t1 = m.bits(1, false, true);
        let lt = bin(m, BinOp::Lt, ra, k, t1);
        m.expr(Expr::Conv {
            kind: ConvKind::Keep,
            a: lt,
            ty,
            span: span(),
        })
    });
    let b = lower_ok(&ex);
    assert_eq!(b.count(OpKind::Undef), 1);
    assert_eq!(run(&b, &[("a", 3)], Dc::Ones), 1);
    assert_eq!(b.diags.len(), 1);
    assert_eq!(b.diags[0].code(), RTL0225);
}

#[test]
fn eq_with_x_const_compares_the_known_bits() {
    // a == 4'b10x0, and with a z bit: the known bits are 0b1101, and their value 0b1000.
    for (x, z) in [("2", "0"), ("0", "2")] {
        for k_first in [false, true] {
            for (op, differs) in [(BinOp::Eq, 0u128), (BinOp::Ne, 1)] {
                let b = lower_ok(&with_x_const(op, k_first, x, z));
                for a in 0..16u128 {
                    let agree = a & 0b1101 == 0b1000;
                    for (dc, dc_bit) in [(Dc::Zero, 0), (Dc::Ones, 1)] {
                        let want = if agree { dc_bit } else { differs };
                        assert_eq!(
                            run(&b, &[("a", a)], dc),
                            want,
                            "{op:?} k_first={k_first} a={a:#b} {dc:?}"
                        );
                    }
                }
            }
        }
    }
    // The case from the source, `a == 4'b10x0`: a known bit that differs is 0.
    let b = lower_ok(&with_x_const(BinOp::Eq, false, "2", "0"));
    assert_eq!(run(&b, &[("a", 0b0000)], Dc::Ones), 0);
    assert_eq!(run(&b, &[("a", 0b1010)], Dc::Zero), 0);
    assert_eq!(run(&b, &[("a", 0b1010)], Dc::Ones), 1);
}

#[test]
fn weq_masks_x_bits() {
    // a ==? 4'b1?0x: bit 3 is 1, bit 2 is z, bit 1 is 0, bit 0 is x. The mask is 0b1010.
    for (op, want_eq) in [(BinOp::Weq, true), (BinOp::Wne, false)] {
        let ex = one_out(&[("a", (4, false, true))], U1, |m, v, ty| {
            let ra = m.refv(v[0]);
            let t = m.expr_ty_of_input(v[0]);
            let k = m.xconst(t, "8", "1", "4");
            bin(m, op, ra, k, ty)
        });
        let b = lower_ok(&ex);
        assert_eq!(b.count(OpKind::And), 1, "{}", b.text());
        assert_eq!(
            b.count(OpKind::Undef),
            0,
            "x and z bits are masked, not lowered"
        );
        let cmps = b.ops(OpKind::Icmp);
        assert_eq!(cmps.len(), 1);
        let pred = Pred::from_code(b.ir.op_attr(cmps[0])[0]).unwrap();
        assert_eq!(pred, if want_eq { Pred::Eq } else { Pred::Ne });
        for a in 0..16u128 {
            let eq = a & 0b1010 == 0b1000;
            assert_eq!(
                run(&b, &[("a", a)], Dc::Zero),
                u128::from(eq == want_eq),
                "{op:?} {a}"
            );
        }
    }
    // Without wildcard bits it is a plain compare.
    let ex = one_out(&[("a", (4, false, true))], U1, |m, v, ty| {
        let ra = m.refv(v[0]);
        let t = m.expr_ty_of_input(v[0]);
        let k = m.konst(t, "9");
        bin(m, BinOp::Weq, ra, k, ty)
    });
    let b = lower_ok(&ex);
    assert_eq!(b.count(OpKind::And), 0);
    assert_eq!(run(&b, &[("a", 9)], Dc::Zero), 1);
    assert_eq!(run(&b, &[("a", 8)], Dc::Zero), 0);
}

#[test]
fn weq_non_constant_is_rtl0213() {
    for op in [BinOp::Weq, BinOp::Wne] {
        let d = one_err(&binary(op, (4, false, true), (4, false, true), U1));
        assert_eq!(d.code(), RTL0213);
        let tok = if op == BinOp::Weq { "==?" } else { "!=?" };
        assert_eq!(
            d.message,
            format!("the right operand of `{tok}` must be a constant")
        );
    }
}

fn shift_ref(op: BinOp, a: u128, wa: u32, sgn: bool, s: u128) -> u128 {
    let m = (1u128 << wa) - 1;
    match op {
        BinOp::Shl | BinOp::Ashl => {
            if s >= u128::from(wa) {
                0
            } else {
                (a << s) & m
            }
        }
        BinOp::Ashr if sgn => {
            let v = signed(a, wa);
            let sh = s.min(u128::from(wa)) as u32;
            ((v >> sh.min(126)) as u128) & m
        }
        // A logical shift, and an arithmetic shift of an unsigned value.
        BinOp::Shr | BinOp::Ashr => {
            if s >= u128::from(wa) {
                0
            } else {
                a >> s
            }
        }
        _ => unreachable!(),
    }
}

#[test]
fn wide_shift_amount_saturates() {
    for op in [BinOp::Shl, BinOp::Shr, BinOp::Ashl, BinOp::Ashr] {
        for sgn in [false, true] {
            let b = lower_ok(&binary(
                op,
                (4, sgn, false),
                (8, false, false),
                (4, sgn, false),
            ));
            for a in 0..16u128 {
                for s in 0..256u128 {
                    assert_eq!(
                        run(&b, &[("a", a), ("b", s)], Dc::Zero),
                        shift_ref(op, a, 4, sgn, s),
                        "{op:?} signed={sgn} a={a} s={s}"
                    );
                }
            }
        }
    }
    // A signed amount is still an unsigned shift count.
    let b = lower_ok(&binary(
        BinOp::Shl,
        (4, false, false),
        (8, true, false),
        (4, false, false),
    ));
    assert_eq!(run(&b, &[("a", 1), ("b", 0xff)], Dc::Zero), 0);
    // A narrower amount is zero-extended.
    for op in [BinOp::Shl, BinOp::Shr, BinOp::Ashr] {
        let b = lower_ok(&binary(
            op,
            (4, true, false),
            (2, false, false),
            (4, true, false),
        ));
        assert_eq!(b.count(OpKind::Mux), 0);
        for a in 0..16u128 {
            for s in 0..4u128 {
                assert_eq!(
                    run(&b, &[("a", a), ("b", s)], Dc::Zero),
                    shift_ref(op, a, 4, true, s)
                );
            }
        }
    }
}

#[test]
fn ashr_unsigned_is_shru() {
    let b = lower_ok(&binary(
        BinOp::Ashr,
        (4, false, false),
        (3, false, false),
        (4, false, false),
    ));
    assert_eq!(b.count(OpKind::ShrU), 1);
    assert_eq!(b.count(OpKind::ShrS), 0);
    let b = lower_ok(&binary(
        BinOp::Ashr,
        (4, true, false),
        (3, false, false),
        (4, true, false),
    ));
    assert_eq!(b.count(OpKind::ShrS), 1);
    assert_eq!(b.count(OpKind::ShrU), 0);
    // `>>` is a logical shift and `<<<` a plain shift left, whatever the signedness.
    let b = lower_ok(&binary(
        BinOp::Shr,
        (4, true, false),
        (3, false, false),
        (4, true, false),
    ));
    assert_eq!(b.count(OpKind::ShrU), 1);
    let b = lower_ok(&binary(
        BinOp::Ashl,
        (4, true, false),
        (3, false, false),
        (4, true, false),
    ));
    assert_eq!(b.count(OpKind::Shl), 1);
}

#[test]
fn pow_forms() {
    // 2 ** e with an unsigned e is a shift.
    let ex = one_out(
        &[("e", (4, false, false))],
        (4, false, false),
        |m, v, ty| {
            let two = m.konst(ty, "2");
            let e = m.refv(v[0]);
            bin(m, BinOp::Pow, two, e, ty)
        },
    );
    let b = lower_ok(&ex);
    assert_eq!(b.count(OpKind::Shl), 1, "{}", b.text());
    assert_eq!(b.count(OpKind::Mul), 0);
    for e in 0..16u128 {
        let want = if e >= 4 { 0 } else { 1u128 << e };
        assert_eq!(run(&b, &[("e", e)], Dc::Zero), want & 0xf, "2**{e}");
    }
    // a ** 3 is two multiplications, and exhaustive.
    let ex = one_out(
        &[("a", (4, false, false))],
        (4, false, false),
        |m, v, ty| {
            let a = m.refv(v[0]);
            let k = m.konst(ty, "3");
            bin(m, BinOp::Pow, a, k, ty)
        },
    );
    let b = lower_ok(&ex);
    assert_eq!(b.count(OpKind::Mul), 2, "{}", b.text());
    for a in 0..16u128 {
        assert_eq!(run(&b, &[("a", a)], Dc::Zero), (a * a * a) & 0xf);
    }
    // Other small exponents: 0, 1, 5 and 8.
    for (n, hex, muls) in [(0u32, "0", 0usize), (1, "1", 0), (5, "5", 3), (8, "8", 3)] {
        let ex = one_out(
            &[("a", (4, false, false))],
            (4, false, false),
            |m, v, ty| {
                let a = m.refv(v[0]);
                let k = m.konst(ty, hex);
                bin(m, BinOp::Pow, a, k, ty)
            },
        );
        let b = lower_ok(&ex);
        for a in 0..16u128 {
            assert_eq!(run(&b, &[("a", a)], Dc::Zero), a.pow(n) & 0xf, "{a} ** {n}");
        }
        assert_eq!(b.count(OpKind::Mul), muls, "a ** {n}");
    }
    // a ** -1 and a ** -2 follow Table 11-4, exhaustively at width 4.
    for (sgn, four) in [(true, false), (false, false), (true, true), (false, true)] {
        for (n, hex) in [(1u32, "ffffffff"), (2, "fffffffe"), (3, "fffffffd")] {
            let ex = one_out(&[("a", (4, sgn, four))], (4, sgn, four), |m, v, ty| {
                let a = m.refv(v[0]);
                let t = m.bits(32, true, false);
                let k = m.konst(t, hex);
                bin(m, BinOp::Pow, a, k, ty)
            });
            let b = lower_ok(&ex);
            for a in 0..16u128 {
                let want = if a == 1 {
                    Some(1)
                } else if sgn && a == 15 {
                    Some(if n % 2 == 0 { 1 } else { 15 })
                } else if a == 0 {
                    None
                } else {
                    Some(0)
                };
                for dc in [Dc::Zero, Dc::Ones] {
                    let got = run(&b, &[("a", a)], dc);
                    match want {
                        Some(w) => assert_eq!(got, w, "sgn={sgn} 4s={four} {a} ** -{n}"),
                        None if four => assert_eq!(got, if dc == Dc::Ones { 15 } else { 0 }),
                        None => assert_eq!(got, 0, "0 ** -{n} in a 2-state type"),
                    }
                }
            }
        }
    }
    // An exponent beyond 64 bits is RTL0224.
    let ex = one_out(
        &[("a", (4, false, false))],
        (4, false, false),
        |m, v, ty| {
            let a = m.refv(v[0]);
            let t = m.bits(72, false, false);
            let k = m.konst(t, "10000000000000000");
            bin(m, BinOp::Pow, a, k, ty)
        },
    );
    let d = one_err(&ex);
    assert_eq!(d.code(), RTL0224);
    assert_eq!(
        d.message,
        "the constant exponent of `**` needs 65 bits; at most 64 are lowered"
    );
    // An exponent with x bits is x.
    let ex = one_out(&[("a", (4, false, true))], (4, false, true), |m, v, ty| {
        let a = m.refv(v[0]);
        let t = m.bits(4, false, true);
        let k = m.xconst(t, "0", "1", "0");
        bin(m, BinOp::Pow, a, k, ty)
    });
    let b = lower_ok(&ex);
    assert_eq!(b.count(OpKind::Undef), 1);
}

#[test]
fn arithmetic_is_exhaustive() {
    for (op, f) in [
        (
            BinOp::Add,
            (|a: u128, b: u128| a + b) as fn(u128, u128) -> u128,
        ),
        (BinOp::Sub, |a, b| a.wrapping_sub(b)),
        (BinOp::Mul, |a, b| a * b),
        (BinOp::And, |a, b| a & b),
        (BinOp::Or, |a, b| a | b),
        (BinOp::Xor, |a, b| a ^ b),
        (BinOp::Xnor, |a, b| !(a ^ b)),
    ] {
        let b = lower_ok(&binary(
            op,
            (4, false, false),
            (4, false, false),
            (4, false, false),
        ));
        for x in 0..16u128 {
            for y in 0..16u128 {
                assert_eq!(
                    run(&b, &[("a", x), ("b", y)], Dc::Zero),
                    f(x, y) & 0xf,
                    "{op:?}"
                );
            }
        }
    }
    for (op, f) in [
        (
            UnaryOp::Neg,
            (|a: u128| a.wrapping_neg()) as fn(u128) -> u128,
        ),
        (UnaryOp::Not, |a| !a),
        (UnaryOp::Plus, |a| a),
    ] {
        let ex = one_out(
            &[("a", (4, false, false))],
            (4, false, false),
            |m, v, ty| {
                let a = m.refv(v[0]);
                un(m, op, a, ty)
            },
        );
        let b = lower_ok(&ex);
        for x in 0..16u128 {
            assert_eq!(run(&b, &[("a", x)], Dc::Zero), f(x) & 0xf, "{op:?}");
        }
    }
}

#[test]
fn reductions_and_logical_operators() {
    for (op, f) in [
        (
            UnaryOp::AndR,
            (|a: u128| u128::from(a == 15)) as fn(u128) -> u128,
        ),
        (UnaryOp::OrR, |a| u128::from(a != 0)),
        (UnaryOp::XorR, |a| u128::from(a.count_ones() % 2 == 1)),
        (UnaryOp::NandR, |a| u128::from(a != 15)),
        (UnaryOp::NorR, |a| u128::from(a == 0)),
        (UnaryOp::XnorR, |a| u128::from(a.count_ones() % 2 == 0)),
        (UnaryOp::Lnot, |a| u128::from(a == 0)),
    ] {
        let ex = one_out(&[("a", (4, false, false))], U1, |m, v, ty| {
            let a = m.refv(v[0]);
            un(m, op, a, ty)
        });
        let b = lower_ok(&ex);
        for x in 0..16u128 {
            assert_eq!(run(&b, &[("a", x)], Dc::Zero), f(x), "{op:?} {x}");
        }
    }
    // Logical operators act on the truth value of 3-bit operands.
    for (op, f) in [
        (
            BinOp::Land,
            (|a: bool, b: bool| a && b) as fn(bool, bool) -> bool,
        ),
        (BinOp::Lor, |a, b| a || b),
        (BinOp::Limp, |a, b| !a || b),
        (BinOp::Leqv, |a, b| a == b),
    ] {
        let b = lower_ok(&binary(op, (3, false, false), (3, true, false), U1));
        for x in 0..8u128 {
            for y in 0..8u128 {
                assert_eq!(
                    run(&b, &[("a", x), ("b", y)], Dc::Zero),
                    u128::from(f(x != 0, y != 0)),
                    "{op:?} {x} {y}"
                );
            }
        }
    }
}

#[test]
fn concat_repl_conv_cond_member() {
    // concat: the first item is the most significant.
    let ex = one_out(
        &[("a", (4, false, false)), ("b", (4, false, false))],
        (8, false, false),
        |m, v, ty| {
            let (ra, rb) = (m.refv(v[0]), m.refv(v[1]));
            m.expr(Expr::Concat {
                items: vec![ra, rb],
                ty,
                span: span(),
            })
        },
    );
    let b = lower_ok(&ex);
    assert_eq!(run(&b, &[("a", 0xa), ("b", 0x5)], Dc::Zero), 0xa5);
    // repl.
    let ex = one_out(
        &[("a", (2, false, false))],
        (6, false, false),
        |m, v, ty| {
            let ra = m.refv(v[0]);
            m.expr(Expr::Repl {
                count: 3,
                a: ra,
                ty,
                span: span(),
            })
        },
    );
    let b = lower_ok(&ex);
    assert_eq!(b.count(OpKind::Replicate), 1);
    assert_eq!(run(&b, &[("a", 2)], Dc::Zero), 0b10_10_10);
    // conv: zero- and sign-extension, truncation and keep.
    for (ti, to, kind, op) in [
        ((4, false), (8, false), ConvKind::Resize, Some(OpKind::Zext)),
        ((4, true), (8, true), ConvKind::Resize, Some(OpKind::Sext)),
        ((4, true), (8, false), ConvKind::Resize, Some(OpKind::Sext)),
        ((4, false), (8, true), ConvKind::Resize, Some(OpKind::Zext)),
        (
            (8, true),
            (4, true),
            ConvKind::Resize,
            Some(OpKind::Extract),
        ),
        ((4, true), (4, false), ConvKind::Keep, None),
    ] {
        let ex = one_out(
            &[("a", (ti.0, ti.1, false))],
            (to.0, to.1, false),
            |m, v, ty| {
                let ra = m.refv(v[0]);
                m.expr(Expr::Conv {
                    kind,
                    a: ra,
                    ty,
                    span: span(),
                })
            },
        );
        let b = lower_ok(&ex);
        if let Some(op) = op {
            assert_eq!(b.count(op), 1, "{ti:?} {to:?}");
        }
        for x in 0..(1u128 << ti.0) {
            let want = if to.0 > ti.0 && ti.1 {
                (signed(x, ti.0) as u128) & ((1 << to.0) - 1)
            } else {
                x & ((1 << to.0) - 1)
            };
            assert_eq!(run(&b, &[("a", x)], Dc::Zero), want, "{ti:?} {to:?} {x}");
        }
    }
    // cond tests the truth value of its condition.
    let ex = one_out(
        &[
            ("c", (3, false, false)),
            ("a", (4, false, false)),
            ("b", (4, false, false)),
        ],
        (4, false, false),
        |m, v, ty| {
            let (c, a, b) = (m.refv(v[0]), m.refv(v[1]), m.refv(v[2]));
            m.expr(Expr::Cond {
                c,
                a,
                b,
                ty,
                span: span(),
            })
        },
    );
    let b = lower_ok(&ex);
    for c in 0..8u128 {
        assert_eq!(
            run(&b, &[("c", c), ("a", 3), ("b", 9)], Dc::Zero),
            if c != 0 { 3 } else { 9 }
        );
    }
    // member: an extract of the packed value.
    let ex = one_out(
        &[("a", (8, false, false))],
        (3, false, false),
        |m, v, ty| {
            let ra = m.refv(v[0]);
            m.expr(Expr::Member {
                base: ra,
                lo: 2,
                width: 3,
                ty,
                span: span(),
            })
        },
    );
    let b = lower_ok(&ex);
    assert_eq!(b.reads, vec![(0, 2, 3)]);
    assert_eq!(run(&b, &[("a", 0b1011_0100)], Dc::Zero), 0b101);
    // $signed and $unsigned keep the bits.
    for name in ["$signed", "$unsigned"] {
        let ex = one_out(&[("a", (4, false, false))], (4, true, false), |m, v, ty| {
            let ra = m.refv(v[0]);
            m.expr(Expr::Sys {
                name: name.to_owned(),
                args: vec![ra],
                ty,
                span: span(),
            })
        });
        let b = lower_ok(&ex);
        assert_eq!(run(&b, &[("a", 0xc)], Dc::Zero), 0xc);
    }
}

#[test]
fn deep_sum_no_stack_overflow() {
    const TERMS: usize = 100_000;
    let ex = one_out(
        &[("a", (8, false, false))],
        (8, false, false),
        |m, v, ty| {
            let mut sum = m.refv(v[0]);
            for _ in 1..TERMS {
                let r = m.refv(v[0]);
                sum = bin(m, BinOp::Add, sum, r, ty);
            }
            sum
        },
    );
    // A 256 KiB stack cannot hold a recursion of this depth.
    let h = std::thread::Builder::new()
        .stack_size(256 * 1024)
        .spawn(move || {
            let b = build(&ex, 0).unwrap();
            let adds = b.count(OpKind::Add);
            let v = run(&b, &[("a", 3)], Dc::Zero);
            drop(ex);
            (adds, v)
        })
        .unwrap();
    let (adds, v) = h.join().unwrap();
    assert_eq!(adds, TERMS - 1);
    assert_eq!(v, (3 * TERMS as u128) & 0xff);
}

#[test]
fn case_equality_is_rtl0302() {
    for (name, op) in [("===", BinOp::Ceq), ("!==", BinOp::Cne)] {
        // The worker sends a construct record and a placeholder node.
        let mut b = ExBuilder::new();
        let t1 = b.bits(1, false, true);
        let u = b.construct("expression", name, span());
        let mut m = b.module("t");
        let y = m.output("y", t1);
        let e = m.expr(Expr::Unsupported {
            use_: u,
            ty: t1,
            span: span(),
        });
        let ry = m.refv(y);
        m.assign(ry, e);
        m.done();
        let ex = b.finish(&[0]);
        let d = one_err(&ex);
        assert_eq!(d.code(), RTL0302);
        assert!(
            d.message.starts_with(&format!(
                "`{name}` in `expression` is not supported (1 time)"
            )),
            "{}",
            d.message
        );
        // A binary node with the operator is refused the same way.
        let ex = binary(op, (4, false, true), (4, false, true), U1_4);
        let d = one_err(&ex);
        assert_eq!(d.code(), RTL0302, "{d:?}");
        assert!(
            d.message
                .starts_with(&format!("`{name}` in `expression` is not supported")),
            "{}",
            d.message
        );
    }
}

#[test]
fn unsupported_expression_is_an_error_whatever_the_row_says() {
    // `$display` is an ignored row, but a value cannot be dropped.
    let mut b = ExBuilder::new();
    let t1 = b.bits(1, false, true);
    let u = b.construct("system", "$display", span());
    let mut m = b.module("t");
    let y = m.output("y", t1);
    let e = m.expr(Expr::Unsupported {
        use_: u,
        ty: t1,
        span: span(),
    });
    let ry = m.refv(y);
    m.assign(ry, e);
    m.done();
    let ex = b.finish(&[0]);
    let d = one_err(&ex);
    assert_eq!(d.code(), RTL0302);
    assert!(
        d.message.starts_with(
            "`$display` in `system` is not supported where its value is needed (1 time)"
        ),
        "{}",
        d.message
    );
    // The same row outside an expression is a note.
    let mut b = ExBuilder::new();
    b.construct("system", "$display", span());
    b.module("t").done();
    let ex = b.finish(&[0]);
    assert!(build(&ex, 0).is_ok());
}

#[test]
fn a_malformed_sys_node_is_refused_without_panic() {
    // The checker refuses these exchanges; lowering must still not panic on one that was
    // changed after the check.
    let valid = one_out(&[("a", (4, false, false))], (4, true, false), |m, v, ty| {
        let a = m.refv(v[0]);
        m.expr(Expr::Sys {
            name: "$signed".to_owned(),
            args: vec![a],
            ty,
            span: span(),
        })
    });
    let sys_at = |ex: &Exchange| {
        ex.modules[0]
            .exprs
            .iter()
            .position(|e| matches!(e, Expr::Sys { .. }))
            .unwrap()
    };
    let mut ex = valid.clone();
    let i = sys_at(&ex);
    if let Expr::Sys { name, .. } = &mut ex.modules[0].exprs[i] {
        "$nosuch".clone_into(name);
    }
    let d = one_err(&ex);
    assert_eq!(d.code(), SYS_NAME);
    assert_eq!(
        d.message,
        "`$nosuch` is not a system function of the exchange"
    );
    let mut ex = valid;
    if let Expr::Sys { args, .. } = &mut ex.modules[0].exprs[i] {
        args.push(0);
    }
    let d = one_err(&ex);
    assert_eq!(d.code(), CALL_ARGS);
    assert_eq!(d.message, "`$signed` takes 1 argument, not 2");
}

#[test]
fn unpacked_and_procedural_forms_are_rtl0223() {
    // An assignment is not a value in a continuous context.
    let ex = one_out(
        &[("a", (4, false, false))],
        (4, false, false),
        |m, v, ty| {
            let (l, r) = (m.refv(v[0]), m.refv(v[0]));
            m.expr(Expr::Assign {
                lhs: l,
                rhs: r,
                nonblocking: false,
                op: None,
                ty,
                span: span(),
            })
        },
    );
    let d = one_err(&ex);
    assert_eq!(d.code(), RTL0223);
    assert_eq!(d.message, "an assignment is not a value here");
}

#[test]
fn window_reads_selected_bits() {
    // Constant selects of a variable read only the selected bits, however they nest.
    let a8 = (8, false, true);
    let cases: Vec<(
        &str,
        (u32, bool, bool),
        Box<dyn FnOnce(&mut ModBuilder<'_>, u32, u32) -> u32>,
        (u32, u32, u32),
        u128,
    )> = vec![
        (
            "index",
            (1, false, true),
            Box::new(|m, v, ty| {
                let base = m.refv(v);
                let t = m.bits(32, true, false);
                let i = m.konst(t, "3");
                m.expr(Expr::Index {
                    base,
                    index: i,
                    left: 7,
                    right: 0,
                    elem: 1,
                    ty,
                    span: span(),
                })
            }),
            (0, 3, 1),
            (0b1011_0101 >> 3) & 1,
        ),
        (
            "range",
            (4, false, true),
            Box::new(|m, v, ty| {
                let base = m.refv(v);
                m.expr(Expr::Range {
                    base,
                    msb: 5,
                    lsb: 2,
                    left: 7,
                    right: 0,
                    elem: 1,
                    ty,
                    span: span(),
                })
            }),
            (0, 2, 4),
            (0b1011_0101 >> 2) & 0xf,
        ),
        (
            "part",
            (3, false, true),
            Box::new(|m, v, ty| {
                let base = m.refv(v);
                let t = m.bits(32, true, false);
                let i = m.konst(t, "6");
                m.expr(Expr::Part {
                    base,
                    start: i,
                    width: 3,
                    dir: PartDir::Down,
                    left: 7,
                    right: 0,
                    elem: 1,
                    ty,
                    span: span(),
                })
            }),
            (0, 4, 3),
            (0b1011_0101 >> 4) & 7,
        ),
        (
            "nested",
            (1, false, true),
            Box::new(|m, v, ty| {
                let base = m.refv(v);
                let t4 = m.bits(4, false, true);
                let r = m.expr(Expr::Range {
                    base,
                    msb: 5,
                    lsb: 2,
                    left: 7,
                    right: 0,
                    elem: 1,
                    ty: t4,
                    span: span(),
                });
                let t = m.bits(32, true, false);
                let i = m.konst(t, "1");
                m.expr(Expr::Index {
                    base: r,
                    index: i,
                    left: 3,
                    right: 0,
                    elem: 1,
                    ty,
                    span: span(),
                })
            }),
            (0, 3, 1),
            (0b1011_0101 >> 3) & 1,
        ),
    ];
    for (name, out, f, read, want) in cases {
        let ex = one_out(&[("a", a8)], out, |m, v, ty| f(m, v[0], ty));
        let b = lower_ok(&ex);
        assert_eq!(b.reads, vec![read], "{name}");
        assert_eq!(run(&b, &[("a", 0b1011_0101)], Dc::Zero), want, "{name}");
    }
    // An out-of-range constant index does not read a window.
    let ex = one_out(
        &[("a", (4, false, false))],
        (1, false, false),
        |m, v, ty| {
            let base = m.refv(v[0]);
            let t = m.bits(32, true, false);
            let i = m.konst(t, "9");
            m.expr(Expr::Index {
                base,
                index: i,
                left: 3,
                right: 0,
                elem: 1,
                ty,
                span: span(),
            })
        },
    );
    let b = lower_ok(&ex);
    assert_eq!(
        run(&b, &[("a", 0xf)], Dc::Ones),
        0,
        "2-state out of range reads 0"
    );
}

/// The bit `idx` of a base with elements `elem` wide, as the Word IR gives it.
fn ref_select(base: u128, first: i64, n: u32, elem: u32, left: i64, right: i64, dc: Dc) -> u128 {
    let (lo, hi) = (left.min(right), left.max(right));
    let desc = left >= right;
    let mut out = 0u128;
    for k in 0..i64::from(n) {
        let idx = first + k;
        let pos = if desc {
            idx - first
        } else {
            first + i64::from(n) - 1 - idx
        };
        for e in 0..i64::from(elem) {
            let bit = if (lo..=hi).contains(&idx) {
                let off = if desc { idx - right } else { right - idx };
                (base >> (off * i64::from(elem) + e)) & 1
            } else {
                u128::from(dc == Dc::Ones)
            };
            out |= bit << (pos * i64::from(elem) + e);
        }
    }
    out
}

#[test]
fn out_of_range_read_by_type() {
    // bit [3:0] a; a[i] with int i
    let two = one_out(
        &[("a", (4, false, false)), ("i", (32, true, false))],
        (1, false, false),
        |m, v, ty| {
            let (base, index) = (m.refv(v[0]), m.refv(v[1]));
            m.expr(Expr::Index {
                base,
                index,
                left: 3,
                right: 0,
                elem: 1,
                ty,
                span: span(),
            })
        },
    );
    let b2 = lower_ok(&two);
    assert_eq!(b2.count(OpKind::Undef), 0);
    assert_eq!(b2.count(OpKind::Mux), 1, "{}", b2.text());
    let four = one_out(
        &[("a", (4, false, true)), ("i", (32, true, false))],
        (1, false, true),
        |m, v, ty| {
            let (base, index) = (m.refv(v[0]), m.refv(v[1]));
            m.expr(Expr::Index {
                base,
                index,
                left: 3,
                right: 0,
                elem: 1,
                ty,
                span: span(),
            })
        },
    );
    let b4 = lower_ok(&four);
    // The bits past the value are the free bits of the `shiftx` itself: no `undef` op.
    assert_eq!(b4.count(OpKind::Undef), 0, "{}", b4.text());
    assert_eq!(b4.count(OpKind::Shiftx), 1, "{}", b4.text());
    for a in 0..16u128 {
        for i in -6i128..=9 {
            let iv = (i as u128) & 0xffff_ffff;
            for dc in [Dc::Zero, Dc::Ones] {
                let in_range = (0..4).contains(&i);
                let want2 = if in_range { (a >> i) & 1 } else { 0 };
                assert_eq!(
                    run(&b2, &[("a", a), ("i", iv)], dc),
                    want2,
                    "bit a={a} i={i}"
                );
                let want4 = if in_range {
                    (a >> i) & 1
                } else {
                    u128::from(dc == Dc::Ones)
                };
                assert_eq!(
                    run(&b4, &[("a", a), ("i", iv)], dc),
                    want4,
                    "logic a={a} i={i}"
                );
            }
        }
    }
    assert_eq!(run(&b2, &[("a", 0xf), ("i", 5)], Dc::Ones), 0);
}

#[test]
fn ascending_range_index() {
    // logic [0:7] a; a[i]: a[0] is bit 7.
    let ex = one_out(
        &[("a", (8, false, true)), ("i", (4, false, false))],
        U1_4,
        |m, v, ty| {
            let (base, index) = (m.refv(v[0]), m.refv(v[1]));
            m.expr(Expr::Index {
                base,
                index,
                left: 0,
                right: 7,
                elem: 1,
                ty,
                span: span(),
            })
        },
    );
    let b = lower_ok(&ex);
    for a in [0x01u128, 0x80, 0xa5, 0x5a, 0xff, 0x00] {
        for i in 0..16u128 {
            for dc in [Dc::Zero, Dc::Ones] {
                let want = if i < 8 {
                    (a >> (7 - i)) & 1
                } else {
                    u128::from(dc == Dc::Ones)
                };
                assert_eq!(run(&b, &[("a", a), ("i", i)], dc), want, "a={a:#x} i={i}");
            }
        }
    }
    assert_eq!(
        run(&b, &[("a", 0x80), ("i", 0)], Dc::Zero),
        1,
        "a[0] is the msb"
    );
}

#[test]
fn signed_index_below_range() {
    // logic [3:0] a; int i = -1 is below the range.
    let ex = one_out(
        &[("a", (4, false, true)), ("i", (32, true, false))],
        U1_4,
        |m, v, ty| {
            let (base, index) = (m.refv(v[0]), m.refv(v[1]));
            m.expr(Expr::Index {
                base,
                index,
                left: 3,
                right: 0,
                elem: 1,
                ty,
                span: span(),
            })
        },
    );
    let b = lower_ok(&ex);
    assert_eq!(run(&b, &[("a", 0xf), ("i", 0xffff_ffff)], Dc::Zero), 0);
    assert_eq!(run(&b, &[("a", 0xf), ("i", 0xffff_ffff)], Dc::Ones), 1);
    assert_eq!(run(&b, &[("a", 0x0), ("i", 0xffff_ffff)], Dc::Ones), 1);
    // logic [15:0] a with a 4-bit index: signed 15 is -1, below the range; unsigned 15 is
    // the top bit.
    for (sgn, in_range) in [(true, false), (false, true)] {
        let ex = one_out(
            &[("a", (16, false, true)), ("i", (4, sgn, false))],
            U1_4,
            |m, v, ty| {
                let (base, index) = (m.refv(v[0]), m.refv(v[1]));
                m.expr(Expr::Index {
                    base,
                    index,
                    left: 15,
                    right: 0,
                    elem: 1,
                    ty,
                    span: span(),
                })
            },
        );
        let b = lower_ok(&ex);
        let (z, o) = (
            run(&b, &[("a", 0x8000), ("i", 15)], Dc::Zero),
            run(&b, &[("a", 0x8000), ("i", 15)], Dc::Ones),
        );
        if in_range {
            assert_eq!((z, o), (1, 1), "unsigned 15 reads a[15]");
        } else {
            assert_eq!((z, o), (0, 1), "signed 15 is -1, out of range");
        }
    }
}

#[test]
fn partial_part_select_per_bit() {
    // logic [3:0] a; a[i +: 4] with i = 2: the low two bits read a[3:2], the high two are
    // undef.
    let part = |dir, left, right, base_ty: Ty, n: u32, elem: u32| {
        one_out(
            &[("a", base_ty), ("i", (32, true, false))],
            (n * elem, false, true),
            move |m, v, ty| {
                let (base, start) = (m.refv(v[0]), m.refv(v[1]));
                m.expr(Expr::Part {
                    base,
                    start,
                    width: n,
                    dir,
                    left,
                    right,
                    elem,
                    ty,
                    span: span(),
                })
            },
        )
    };
    let b = lower_ok(&part(PartDir::Up, 3, 0, (4, false, true), 4, 1));
    assert_eq!(run(&b, &[("a", 0b1011), ("i", 2)], Dc::Zero), 0b0010);
    assert_eq!(run(&b, &[("a", 0b1011), ("i", 2)], Dc::Ones), 0b1110);
    // Every start, every value, both undef values, all four shapes against the rule.
    let shapes = [
        (PartDir::Up, 3i32, 0i32, 1u32, 4u32),
        (PartDir::Down, 3, 0, 1, 3),
        (PartDir::Up, 0, 3, 1, 2),
        (PartDir::Down, 0, 3, 1, 2),
        (PartDir::Up, 3, 0, 2, 2),
        (PartDir::Up, 5, 2, 1, 2),
    ];
    for (dir, left, right, elem, n) in shapes {
        let nel = (left - right).unsigned_abs() + 1;
        let base_w = nel * elem;
        let ex = part(dir, left, right, (base_w, false, true), n, elem);
        let b = lower_ok(&ex);
        for a in 0..(1u128 << base_w.min(8)) {
            for i in -8i64..=12 {
                let first = match dir {
                    PartDir::Up => i,
                    PartDir::Down => i - i64::from(n) + 1,
                };
                for dc in [Dc::Zero, Dc::Ones] {
                    let want = ref_select(a, first, n, elem, i64::from(left), i64::from(right), dc);
                    let got = run(&b, &[("a", a), ("i", (i as u128) & 0xffff_ffff)], dc);
                    assert_eq!(
                        got, want,
                        "{dir:?} [{left}:{right}] n={n} elem={elem} a={a:#b} i={i} {dc:?}"
                    );
                }
            }
        }
    }
    // A constant start gives the same bits without arithmetic.
    let ex = one_out(&[("a", (4, false, true))], (4, false, true), |m, v, ty| {
        let base = m.refv(v[0]);
        let t = m.bits(32, true, false);
        let start = m.konst(t, "2");
        m.expr(Expr::Part {
            base,
            start,
            width: 4,
            dir: PartDir::Up,
            left: 3,
            right: 0,
            elem: 1,
            ty,
            span: span(),
        })
    });
    let b = lower_ok(&ex);
    assert_eq!(b.count(OpKind::Mux), 0);
    assert_eq!(
        b.count(OpKind::Add) + b.count(OpKind::Mul) + b.count(OpKind::ShrU),
        0
    );
    assert_eq!(run(&b, &[("a", 0b1011)], Dc::Zero), 0b0010);
    assert_eq!(run(&b, &[("a", 0b1011)], Dc::Ones), 0b1110);
}

#[test]
fn inside_wildcard_items() {
    // a inside {4'b1?0x}: bit 3 is 1, bit 2 is z, bit 1 is 0, bit 0 is x; mask 0b1010.
    let inside = |items: Vec<u32>| {
        one_out(
            &[("a", (4, false, true)), ("b", (4, false, true))],
            U1,
            move |m, v, ty| {
                let a = m.refv(v[0]);
                let t = m.bits(4, false, true);
                let mut list = Vec::new();
                for kind in items {
                    // The worker writes a fresh node for each use, so a single value is two
                    // equal nodes.
                    let one = |m: &mut ModBuilder<'_>| match kind {
                        0 => m.xconst(t, "8", "1", "4"),
                        1 => m.konst(t, "3"),
                        _ => m.refv(v[1]),
                    };
                    let (lo, hi) = (one(m), one(m));
                    list.push(InsideItem {
                        lo: Some(lo),
                        hi: Some(hi),
                    });
                }
                m.expr(Expr::Inside {
                    a,
                    items: list,
                    ty,
                    span: span(),
                })
            },
        )
    };
    let b = lower_ok(&inside(vec![0]));
    assert_eq!(b.count(OpKind::Undef), 0);
    for a in 0..16u128 {
        assert_eq!(
            run(&b, &[("a", a), ("b", 0)], Dc::Zero),
            u128::from(a & 0b1010 == 0b1000),
            "{a}"
        );
    }
    // Several items are an OR; a computed item is a plain compare.
    let b = lower_ok(&inside(vec![0, 1, 2]));
    assert_eq!(b.count(OpKind::Or), 1);
    for a in 0..16u128 {
        for bb in 0..16u128 {
            let want = a & 0b1010 == 0b1000 || a == 3 || a == bb;
            assert_eq!(
                run(&b, &[("a", a), ("b", bb)], Dc::Zero),
                u128::from(want),
                "{a} {bb}"
            );
        }
    }
}

#[test]
fn inside_ranges() {
    let range = |a: Ty, lo: &'static str, hi: &'static str, bound: Ty| {
        one_out(&[("a", a)], U1, move |m, v, ty| {
            let ra = m.refv(v[0]);
            let t = m.bits(bound.0, bound.1, bound.2);
            let (l, h) = (m.konst(t, lo), m.konst(t, hi));
            m.expr(Expr::Inside {
                a: ra,
                items: vec![InsideItem {
                    lo: Some(l),
                    hi: Some(h),
                }],
                ty,
                span: span(),
            })
        })
    };
    // Unsigned [3:6].
    let b = lower_ok(&range((4, false, false), "3", "6", (4, false, false)));
    assert_eq!(b.count(OpKind::Icmp), 2);
    for a in 0..16u128 {
        assert_eq!(
            run(&b, &[("a", a)], Dc::Zero),
            u128::from((3..=6).contains(&a))
        );
    }
    // Signed [-2:3]: all signed, so the compares are signed.
    let b = lower_ok(&range((4, true, false), "e", "3", (4, true, false)));
    let preds: Vec<u32> = b
        .ops(OpKind::Icmp)
        .iter()
        .map(|o| b.ir.op_attr(*o)[0])
        .collect();
    assert_eq!(
        preds,
        vec![u32::from(Pred::Sge.code()), u32::from(Pred::Sle.code())]
    );
    for a in 0..16u128 {
        assert_eq!(
            run(&b, &[("a", a)], Dc::Zero),
            u128::from((-2..=3).contains(&signed(a, 4)))
        );
    }
    // A signed value with unsigned bounds compares unsigned: 0xe is 14, not -2.
    let b = lower_ok(&range((4, true, false), "e", "f", (4, false, false)));
    for a in 0..16u128 {
        assert_eq!(run(&b, &[("a", a)], Dc::Zero), u128::from(a >= 14));
    }
    // Narrower bounds are extended: an unsigned 8-bit value in the 4-bit range [3:6].
    let b = lower_ok(&range((8, false, false), "3", "6", (4, false, false)));
    for a in 0..256u128 {
        assert_eq!(
            run(&b, &[("a", a)], Dc::Zero),
            u128::from((3..=6).contains(&a))
        );
    }
    // A range with an x bound (IEEE 1800-2023 11.4.7: `0 && x` is 0; our reading of 11.4.13):
    // [x:6] is 0 where the known bound excludes the value (a > 6) and x elsewhere; [6:x] is
    // the mirror; two x bounds are x everywhere.
    let xr = |lo: (&'static str, &'static str), hi: (&'static str, &'static str)| {
        one_out(&[("a", (4, false, true))], U1_4, move |m, v, ty| {
            let ra = m.refv(v[0]);
            let t = m.bits(4, false, true);
            let bound = |m: &mut ModBuilder<'_>, b: (&str, &str)| {
                if b.1 == "0" {
                    m.konst(t, b.0)
                } else {
                    m.xconst(t, "0", b.1, "0")
                }
            };
            let (l, h) = (bound(m, lo), bound(m, hi));
            m.expr(Expr::Inside {
                a: ra,
                items: vec![InsideItem {
                    lo: Some(l),
                    hi: Some(h),
                }],
                ty,
                span: span(),
            })
        })
    };
    let b = lower_ok(&xr(("0", "1"), ("6", "0")));
    for a in 0..16u128 {
        let want = |dc| if a > 6 { 0 } else { dc };
        assert_eq!(run(&b, &[("a", a)], Dc::Zero), want(0), "[x:6] a={a}");
        assert_eq!(run(&b, &[("a", a)], Dc::Ones), want(1), "[x:6] a={a}");
    }
    let b = lower_ok(&xr(("9", "0"), ("0", "1")));
    for a in 0..16u128 {
        let want = |dc| if a < 9 { 0 } else { dc };
        assert_eq!(run(&b, &[("a", a)], Dc::Zero), want(0), "[9:x] a={a}");
        assert_eq!(run(&b, &[("a", a)], Dc::Ones), want(1), "[9:x] a={a}");
    }
    let b = lower_ok(&xr(("0", "1"), ("0", "3")));
    assert_eq!(b.count(OpKind::Icmp), 0);
    for a in 0..16u128 {
        assert_eq!(run(&b, &[("a", a)], Dc::Ones), 1, "[x:x] a={a}");
        assert_eq!(run(&b, &[("a", a)], Dc::Zero), 0, "[x:x] a={a}");
    }
}

#[test]
fn inside_dollar_bounds_always_hold() {
    // IEEE 1800-2023 11.4.13, page 289: `$` is the lowest or highest value of the type of the
    // tested value, so that side of the range always holds and costs no compare.
    let open = |a: Ty, lo: Option<&'static str>, hi: Option<&'static str>| {
        one_out(&[("a", a)], U1, move |m, v, ty| {
            let ra = m.refv(v[0]);
            let t = m.bits(a.0, a.1, a.2);
            let lo = lo.map(|x| m.konst(t, x));
            let hi = hi.map(|x| m.konst(t, x));
            m.expr(Expr::Inside {
                a: ra,
                items: vec![InsideItem { lo, hi }],
                ty,
                span: span(),
            })
        })
    };
    // Unsigned [$:5] and [10:$].
    let b = lower_ok(&open((4, false, false), None, Some("5")));
    assert_eq!(b.count(OpKind::Icmp), 1);
    for a in 0..16u128 {
        assert_eq!(run(&b, &[("a", a)], Dc::Zero), u128::from(a <= 5), "{a}");
    }
    let b = lower_ok(&open((4, false, false), Some("a"), None));
    assert_eq!(b.count(OpKind::Icmp), 1);
    for a in 0..16u128 {
        assert_eq!(run(&b, &[("a", a)], Dc::Zero), u128::from(a >= 10), "{a}");
    }
    // Signed [$:-2] compares signed: the lowest value is -8, not 0.
    let b = lower_ok(&open((4, true, false), None, Some("e")));
    for a in 0..16u128 {
        assert_eq!(
            run(&b, &[("a", a)], Dc::Zero),
            u128::from(signed(a, 4) <= -2),
            "{a}"
        );
    }
    // Both bounds `$` hold for every value.
    let b = lower_ok(&open((4, false, false), None, None));
    assert_eq!(b.count(OpKind::Icmp), 0);
    for a in 0..16u128 {
        assert_eq!(run(&b, &[("a", a)], Dc::Zero), 1, "{a}");
    }
    // The bounds that are there decide the signedness: a signed value with an unsigned bound
    // compares unsigned.
    let ex = one_out(&[("a", (4, true, false))], U1, |m, v, ty| {
        let ra = m.refv(v[0]);
        let t = m.bits(4, false, false);
        let hi = m.konst(t, "5");
        m.expr(Expr::Inside {
            a: ra,
            items: vec![InsideItem {
                lo: None,
                hi: Some(hi),
            }],
            ty,
            span: span(),
        })
    });
    let b = lower_ok(&ex);
    for a in 0..16u128 {
        assert_eq!(run(&b, &[("a", a)], Dc::Zero), u128::from(a <= 5), "{a}");
    }
}

#[test]
fn countones_and_onehot() {
    for w in [1u32, 2, 4, 5] {
        for (name, out) in [
            ("$countones", (32, true, false)),
            ("$onehot", U1),
            ("$onehot0", U1),
        ] {
            let ex = one_out(&[("a", (w, false, false))], out, |m, v, ty| {
                let a = m.refv(v[0]);
                m.expr(Expr::Sys {
                    name: name.to_owned(),
                    args: vec![a],
                    ty,
                    span: span(),
                })
            });
            let b = lower_ok(&ex);
            for a in 0..(1u128 << w) {
                let n = u128::from(a.count_ones());
                let want = match name {
                    "$countones" => n,
                    "$onehot" => u128::from(n == 1),
                    _ => u128::from(n <= 1),
                };
                assert_eq!(run(&b, &[("a", a)], Dc::Zero), want, "{name} w={w} a={a}");
            }
        }
    }
    // The count is an adder tree of bits.
    let ex = one_out(
        &[("a", (4, false, false))],
        (32, true, false),
        |m, v, ty| {
            let a = m.refv(v[0]);
            m.expr(Expr::Sys {
                name: "$countones".to_owned(),
                args: vec![a],
                ty,
                span: span(),
            })
        },
    );
    let b = lower_ok(&ex);
    assert_eq!(b.count(OpKind::Add), 3);
    assert_eq!(b.count(OpKind::Zext), 5, "four bits and the result");
}

#[test]
fn spans_follow_expressions() {
    let mut b = ExBuilder::new();
    let f1 = b.file("lib/other.sv");
    let t4 = b.bits(4, false, true);
    let t8 = b.bits(8, false, true);
    let sp = |file, start, end| Span { file, start, end };
    let mut m = b.module("t");
    let a = m.input("a", t4);
    let y = m.output("y", t8);
    let ra = m.expr(Expr::Ref {
        var: a,
        ty: t4,
        span: sp(0, 1, 2),
    });
    let k = m.expr(Expr::Const {
        value: "8".into(),
        x: "5".into(),
        z: "0".into(),
        ty: t4,
        span: sp(f1, 10, 15),
    });
    let sum = m.expr(Expr::Binary {
        op: BinOp::Add,
        a: ra,
        b: k,
        ty: t4,
        span: sp(f1, 3, 20),
    });
    let ext = m.expr(Expr::Conv {
        kind: ConvKind::Resize,
        a: sum,
        ty: t8,
        span: sp(0, 30, 40),
    });
    let ry = m.refv(y);
    m.assign(ry, ext);
    m.done();
    let ex = b.finish(&[0]);
    let built = lower_ok(&ex);
    let span_of = |kind: OpKind| -> Vec<(String, u32, u32)> {
        built
            .ops(kind)
            .iter()
            .map(|o| {
                let s = built
                    .ir
                    .op_span(*o)
                    .unwrap_or_else(|| panic!("{kind:?} has no span"));
                (s.file.to_owned(), s.start, s.end)
            })
            .collect()
    };
    let other = |s, e| ("lib/other.sv".to_owned(), s, e);
    assert_eq!(span_of(OpKind::Add), vec![other(3, 20)]);
    assert_eq!(span_of(OpKind::Zext), vec![("test.sv".to_owned(), 30, 40)]);
    assert_eq!(span_of(OpKind::Const), vec![other(10, 15), other(10, 15)]);
    assert_eq!(span_of(OpKind::Undef), vec![other(10, 15), other(10, 15)]);
    assert_eq!(span_of(OpKind::Concat), vec![other(10, 15)]);
}

#[test]
fn lowering_is_deterministic() {
    let ex = one_out(
        &[("a", (4, true, true)), ("b", (4, true, true))],
        (4, true, true),
        |m, v, ty| {
            let (a, b) = (m.refv(v[0]), m.refv(v[1]));
            let d = bin(m, BinOp::Div, a, b, ty);
            let (a2, b2) = (m.refv(v[0]), m.refv(v[1]));
            let s = bin(m, BinOp::Shl, a2, b2, ty);
            bin(m, BinOp::Add, d, s, ty)
        },
    );
    assert_eq!(lower_ok(&ex).text(), lower_ok(&ex).text());
}

#[test]
fn resize_and_truth_carry_the_span_of_their_operand() {
    use craft_word::{OpSpec, SrcSpan, WordIr};

    use super::super::Cx;
    use super::{resize, truth};
    use crate::fold::Fold;

    let ex = one_out(&[], (4, false, false), |m, _, ty| m.konst(ty, "3"));
    let mut ir = WordIr::new();
    let m = ir.add_module("t").unwrap();
    let sp = Some(SrcSpan {
        file: "f.sv",
        start: 7,
        end: 9,
    });
    let op = ir
        .add_op(
            m,
            OpSpec::Input {
                name: "a",
                width: 4,
            },
            None,
            sp,
        )
        .unwrap();
    let a = craft_word::ValueId::new(ir.op_results(op).start);
    let (mut fold, mut diags) = (Fold::default(), Vec::new());
    let layouts = crate::lower::name::Layouts::new(&ex);
    let mut cx = Cx {
        ex: &ex,
        md: &ex.modules[0],
        ir: &mut ir,
        m,
        fold: &mut fold,
        diags: &mut diags,
        opts: &OPTS,
        layouts: &layouts,
        known: std::collections::BTreeMap::new(),
        known_expr: std::collections::BTreeMap::new(),
        roots: std::collections::BTreeMap::new(),
        kept: std::collections::BTreeSet::new(),
        x_reads: 0,
        array_casts: Vec::new(),
        mems: crate::lower::memory::Mems::default(),
    };
    let wide = resize(&mut cx, a, 8, true);
    let narrow = resize(&mut cx, a, 2, false);
    let same = resize(&mut cx, a, 4, false);
    let bit = truth(&mut cx, a);
    assert_eq!(same, a);
    assert_eq!(
        truth(&mut cx, bit),
        bit,
        "a one-bit value is its own truth value"
    );
    assert_eq!(diags.len(), 0, "{diags:?}");
    let kinds: Vec<(OpKind, u32)> = [wide, narrow, bit]
        .iter()
        .map(|v| {
            let op = ir.value_op(*v);
            let s = ir.op_span(op).unwrap();
            assert_eq!((s.file, s.start, s.end), ("f.sv", 7, 9));
            (ir.op_kind(op), ir.value_width(*v))
        })
        .collect();
    assert_eq!(
        kinds,
        vec![(OpKind::Sext, 8), (OpKind::Extract, 2), (OpKind::OrR, 1)]
    );
}

#[test]
fn const_slice_reads_bits_of_a_constant_through_slices_extensions_and_concats() {
    use craft_word::{Bits, OpSpec, ValueId, WordIr};

    use super::super::Cx;
    use super::support::const_extract;
    use crate::fold::Fold;

    let ex = one_out(&[], (4, false, false), |m, _, ty| m.konst(ty, "3"));
    let mut ir = WordIr::new();
    let m = ir.add_module("t").unwrap();
    let (mut fold, mut diags) = (Fold::default(), Vec::new());
    let layouts = crate::lower::name::Layouts::new(&ex);
    let mut cx = Cx {
        ex: &ex,
        md: &ex.modules[0],
        ir: &mut ir,
        m,
        fold: &mut fold,
        diags: &mut diags,
        opts: &OPTS,
        layouts: &layouts,
        known: std::collections::BTreeMap::new(),
        known_expr: std::collections::BTreeMap::new(),
        roots: std::collections::BTreeMap::new(),
        kept: std::collections::BTreeSet::new(),
        x_reads: 0,
        array_casts: Vec::new(),
        mems: crate::lower::memory::Mems::default(),
    };
    let add = |cx: &mut Cx<'_>, spec: OpSpec<'_>| -> ValueId {
        let op = cx.ir.add_op(cx.m, spec, None, None).unwrap();
        ValueId::new(cx.ir.op_results(op).start)
    };
    let c8 = Bits::from_words(8, &[0xa5]).unwrap();
    let c4f = Bits::from_words(4, &[0xf]).unwrap();
    let (c4h, c4l) = (
        Bits::from_words(4, &[0x3]).unwrap(),
        Bits::from_words(4, &[0x5]).unwrap(),
    );
    let k8 = add(&mut cx, OpSpec::Const(&c8));
    let kf = add(&mut cx, OpSpec::Const(&c4f));
    let (kh, kl) = (
        add(&mut cx, OpSpec::Const(&c4h)),
        add(&mut cx, OpSpec::Const(&c4l)),
    );
    // A constant: bits inside it, and no neighbouring bits.
    assert_eq!(const_extract(&cx, k8, 2, 4), Some(0x9));
    assert_eq!(const_extract(&cx, k8, 4, 4), Some(0xa));
    assert_eq!(const_extract(&cx, k8, 6, 4), None);
    assert_eq!(const_extract(&cx, k8, 8, 1), None);
    // An extract adds its offset.
    let s = add(
        &mut cx,
        OpSpec::Extract {
            a: k8,
            low: 2,
            width: 4,
        },
    );
    assert_eq!(const_extract(&cx, s, 0, 4), Some(0x9));
    assert_eq!(const_extract(&cx, s, 1, 3), Some(0x4));
    assert_eq!(const_extract(&cx, s, 2, 4), None);
    // A zero extension: the bits of the operand, and no bit above it.
    let z = add(
        &mut cx,
        OpSpec::Ext {
            kind: OpKind::Zext,
            a: kf,
            width: 8,
        },
    );
    assert_eq!(const_extract(&cx, z, 0, 4), Some(0xf));
    assert_eq!(const_extract(&cx, z, 2, 2), Some(0x3));
    assert_eq!(const_extract(&cx, z, 2, 4), None);
    assert_eq!(const_extract(&cx, z, 0, 8), None);
    // A concatenation: the first operand is the most significant, and a range across two
    // operands is not read.
    let cat = add(
        &mut cx,
        OpSpec::Nary {
            kind: OpKind::Concat,
            args: &[kh, kl],
        },
    );
    assert_eq!(const_extract(&cx, cat, 0, 4), Some(0x5));
    assert_eq!(const_extract(&cx, cat, 4, 4), Some(0x3));
    assert_eq!(const_extract(&cx, cat, 2, 4), None);
    // A constant of more than 128 bits is not read.
    assert_eq!(const_extract(&cx, k8, 0, 129), None);
}

fn keep(m: &mut ModBuilder<'_>, a: u32, ty: u32) -> u32 {
    m.expr(Expr::Conv {
        kind: ConvKind::Keep,
        a,
        ty,
        span: span(),
    })
}

#[test]
fn four_state_constants_in_two_state_conversions_are_zero() {
    // bit [3:0] y = 4'b1x0x; gives 4'b1000 (IEEE 1800-2023 6.11.2).
    let ex = one_out(&[], (4, false, false), |m, _, ty| {
        let t = m.bits(4, false, true);
        let k = m.xconst(t, "8", "5", "0");
        keep(m, k, ty)
    });
    let b = lower_ok(&ex);
    assert_eq!(b.count(OpKind::Undef), 0, "{}", b.text());
    assert_eq!(run(&b, &[], Dc::Ones), 8);
    assert_eq!(run(&b, &[], Dc::Zero), 8);
    assert_eq!(b.diags.len(), 0, "{:?}", b.diags);
    // A z bit is 0 as well, and is not a tri-state driver.
    let ex = one_out(&[], (4, false, false), |m, _, ty| {
        let t = m.bits(4, false, true);
        let k = m.xconst(t, "8", "0", "2");
        keep(m, k, ty)
    });
    assert_eq!(run(&lower_ok(&ex), &[], Dc::Ones), 8);
    // bit y = (a == 4'b10x0); the known bits decide when they differ, otherwise x stays a
    // undef, with a note.
    let ex = one_out(&[("a", (4, false, true))], BIT, |m, v, ty| {
        let ra = m.refv(v[0]);
        let t = m.bits(4, false, true);
        let k = m.xconst(t, "8", "2", "0");
        let t1 = m.bits(1, false, true);
        let eq = bin(m, BinOp::Eq, ra, k, t1);
        keep(m, eq, ty)
    });
    let b = lower_ok(&ex);
    assert_eq!(run(&b, &[("a", 0b0000)], Dc::Ones), 0);
    assert_eq!(run(&b, &[("a", 0b1000)], Dc::Zero), 0);
    assert_eq!(run(&b, &[("a", 0b1000)], Dc::Ones), 1);
    assert_eq!(b.diags.len(), 1);
    assert_eq!(b.diags[0].code(), RTL0225);
    // a ==? bit'(4'b1x0x): bit 0 is 0, so no bit is a wildcard.
    let ex = one_out(&[("a", (4, false, true))], U1, |m, v, ty| {
        let ra = m.refv(v[0]);
        let t = m.bits(4, false, true);
        let k = m.xconst(t, "8", "5", "0");
        let t2 = m.bits(4, false, false);
        let k2 = keep(m, k, t2);
        bin(m, BinOp::Weq, ra, k2, ty)
    });
    let b = lower_ok(&ex);
    assert_eq!(b.count(OpKind::And), 0, "{}", b.text());
    for a in 0..16u128 {
        assert_eq!(run(&b, &[("a", a)], Dc::Zero), u128::from(a == 8), "{a}");
    }
}

#[test]
fn unknown_values_in_two_state_conversions_stay_undef_with_a_folded_note() {
    // Division by zero and an index out of range, converted to bit types.
    let div = |m: &mut ModBuilder<'_>, v: &[u32]| {
        let (a, b) = (m.refv(v[0]), m.refv(v[1]));
        let t = m.bits(4, false, true);
        bin(m, BinOp::Div, a, b, t)
    };
    let ex = one_out(
        &[("a", (4, false, true)), ("b", (4, false, true))],
        (4, false, false),
        |m, v, ty| {
            let d = div(m, v);
            keep(m, d, ty)
        },
    );
    let b = lower_ok(&ex);
    assert_eq!(run(&b, &[("a", 5), ("b", 0)], Dc::Ones), 15);
    assert_eq!(run(&b, &[("a", 5), ("b", 0)], Dc::Zero), 0);
    assert_eq!(run(&b, &[("a", 9), ("b", 3)], Dc::Ones), 3);
    assert_eq!(b.diags.len(), 1);
    let d = &b.diags[0];
    assert_eq!(d.code(), RTL0225);
    assert_eq!(d.severity(), craft_api::diag::Severity::Note);
    assert_eq!(
        d.message,
        "an unknown value reaches a 2-state conversion and is treated as don't care (1 time)"
    );
    // Two conversions fold into one note with the count; the out-of-range read stays a
    // undef.
    let ex = one_out(
        &[
            ("a", (4, false, true)),
            ("b", (4, false, true)),
            ("i", (32, true, false)),
        ],
        (5, false, false),
        |m, v, ty| {
            let d = div(m, v);
            let t4 = m.bits(4, false, false);
            let c1 = keep(m, d, t4);
            let (base, index) = (m.refv(v[0]), m.refv(v[2]));
            let t1 = m.bits(1, false, true);
            let sel = m.expr(Expr::Index {
                base,
                index,
                left: 3,
                right: 0,
                elem: 1,
                ty: t1,
                span: span(),
            });
            let t1b = m.bits(1, false, false);
            let c2 = keep(m, sel, t1b);
            m.expr(Expr::Concat {
                items: vec![c1, c2],
                ty,
                span: span(),
            })
        },
    );
    let b = lower_ok(&ex);
    assert_eq!(b.diags.len(), 1, "{:?}", b.diags);
    assert_eq!(b.diags[0].payload["count"], 2);
    assert_eq!(
        b.diags[0].message,
        "an unknown value reaches a 2-state conversion and is treated as don't care (2 times)"
    );
    let ins = [("a", 0xf), ("b", 1), ("i", 7)];
    assert_eq!(run(&b, &ins, Dc::Zero) >> 1, 15, "a / b is 15");
    assert_eq!(
        run(&b, &ins, Dc::Ones) & 1,
        1,
        "the bit read out of range is undef"
    );
    // A variable that cannot be x is converted without a note.
    let ex = one_out(&[("a", (4, false, true))], (4, false, false), |m, v, ty| {
        let a = m.refv(v[0]);
        keep(m, a, ty)
    });
    assert_eq!(lower_ok(&ex).diags.len(), 0);
}

#[test]
fn inside_extends_to_the_common_width_and_sign_of_the_set() {
    // Signed 4-bit `a` with the items 8'sd-1 and 8'd3: the set is not all signed, so it is
    // unsigned 8 bits wide, and a = -1 (0xf) is 15, not 255.
    let ex = one_out(&[("a", (4, true, false))], U1, |m, v, ty| {
        let a = m.refv(v[0]);
        let ts = m.bits(8, true, false);
        let tu = m.bits(8, false, false);
        let mut items = Vec::new();
        for (t, val) in [(ts, "ff"), (tu, "3")] {
            // A single value is two equal nodes.
            let (lo, hi) = (m.konst(t, val), m.konst(t, val));
            items.push(InsideItem {
                lo: Some(lo),
                hi: Some(hi),
            });
        }
        m.expr(Expr::Inside {
            a,
            items,
            ty,
            span: span(),
        })
    });
    let b = lower_ok(&ex);
    assert_eq!(b.count(OpKind::Sext), 0, "{}", b.text());
    for a in 0..16u128 {
        assert_eq!(run(&b, &[("a", a)], Dc::Zero), u128::from(a == 3), "a={a}");
    }
    // All signed: -1 is -1 at every width.
    let ex = one_out(&[("a", (4, true, false))], U1, |m, v, ty| {
        let a = m.refv(v[0]);
        let ts = m.bits(8, true, false);
        let (lo, hi) = (m.konst(ts, "ff"), m.konst(ts, "ff"));
        m.expr(Expr::Inside {
            a,
            items: vec![InsideItem {
                lo: Some(lo),
                hi: Some(hi),
            }],
            ty,
            span: span(),
        })
    });
    let b = lower_ok(&ex);
    for a in 0..16u128 {
        assert_eq!(run(&b, &[("a", a)], Dc::Zero), u128::from(a == 15), "a={a}");
    }
    // The common width also holds for ranges and wildcard items.
    let ex = one_out(&[("a", (8, false, false))], U1, |m, v, ty| {
        let a = m.refv(v[0]);
        let t = m.bits(4, true, false);
        let (lo, hi) = (m.konst(t, "e"), m.konst(t, "3"));
        m.expr(Expr::Inside {
            a,
            items: vec![InsideItem {
                lo: Some(lo),
                hi: Some(hi),
            }],
            ty,
            span: span(),
        })
    });
    let b = lower_ok(&ex);
    for a in 0..256u128 {
        // Unsigned set: the bound 0xe is 14, and 3 is below it, so nothing is inside.
        assert_eq!(run(&b, &[("a", a)], Dc::Zero), 0, "a={a}");
    }
}

/// The reordered stream by the words of IEEE 1800-2023 11.4.14.2 (page 292), on the bit string
/// of `v` in `n` bits, left-most bit first: the stream is sliced into blocks of `block` bits
/// starting with the right-most bit, the last (left-most) block keeps the bits that remain,
/// and the blocks are streamed right to left, each with its bits in order.
fn streamed(v: u128, n: u32, block: u32) -> u128 {
    let bits: Vec<bool> = (0..n).rev().map(|i| v >> i & 1 == 1).collect();
    let mut blocks: Vec<Vec<bool>> = Vec::new();
    let mut end = bits.len();
    while end > 0 {
        let start = end.saturating_sub(block as usize);
        blocks.push(bits[start..end].to_vec());
        end = start;
    }
    blocks
        .concat()
        .iter()
        .fold(0, |acc, b| acc << 1 | u128::from(*b))
}

fn reorder_of(n: u32, block: u32) -> Built {
    lower_ok(&one_out(
        &[("a", (n, false, false))],
        (n, false, false),
        |m, v, ty| {
            let a = m.refv(v[0]);
            m.expr(Expr::Reorder {
                a,
                block,
                ty,
                span: span(),
            })
        },
    ))
}

#[test]
fn reorder_cuts_blocks_from_the_right_and_reverses_them() {
    // The examples of the standard (page 292).
    let b = reorder_of(6, 4);
    assert_eq!(run(&b, &[("a", 0b11_0101)], Dc::Zero), 0b01_0111);
    let b = reorder_of(8, 1);
    assert_eq!(run(&b, &[("a", 0b0011_0101)], Dc::Zero), 0b1010_1100);
    // int j = {"A", "B", "C", "D"}: `{<< byte {j}}` is "D" "C" "B" "A" and `{<< 16 {j}}` is
    // "C" "D" "A" "B".
    let j = 0x4142_4344;
    assert_eq!(run(&reorder_of(32, 8), &[("a", j)], Dc::Zero), 0x4443_4241);
    assert_eq!(run(&reorder_of(32, 16), &[("a", j)], Dc::Zero), 0x4344_4142);
    // `{<< 2 {{<< {4'b1101}}}}` is 4'b1110: the inner stream is 4'b1011.
    assert_eq!(run(&reorder_of(4, 1), &[("a", 0b1101)], Dc::Zero), 0b1011);
    assert_eq!(run(&reorder_of(4, 2), &[("a", 0b1011)], Dc::Zero), 0b1110);
    // Every block size, also one that does not divide the width and one that is not below it,
    // against the words of the standard, exhaustively up to 9 bits.
    for n in 1..=9u32 {
        for block in 1..=n + 1 {
            let b = reorder_of(n, block);
            for a in 0..1u128 << n {
                assert_eq!(
                    run(&b, &[("a", a)], Dc::Zero),
                    streamed(a, n, block),
                    "n={n} block={block} a={a:#b}"
                );
            }
        }
    }
    // Wide values, on a few patterns.
    for (n, block) in [(24, 8), (31, 5), (64, 4), (100, 7), (128, 8), (127, 3)] {
        let b = reorder_of(n, block);
        for a in [
            1u128,
            0xdead_beef_u128,
            0x0123_4567_89ab_cdef_0f1e_2d3c_4b5a_6978,
            u128::MAX >> (128 - n),
        ] {
            let a = a & (u128::MAX >> (128 - n));
            assert_eq!(
                run(&b, &[("a", a)], Dc::Zero),
                streamed(a, n, block),
                "n={n} block={block}"
            );
        }
    }
}

#[test]
fn a_block_of_the_width_or_more_is_no_reorder() {
    for block in [8, 9, 100] {
        let b = reorder_of(8, block);
        assert_eq!(b.count(OpKind::Extract), 0, "block {block}");
        assert_eq!(b.count(OpKind::Concat), 0, "block {block}");
    }
}

#[test]
fn reorder_reads_its_operand_once() {
    let b = reorder_of(16, 4);
    assert_eq!(b.reads, [(0, 0, 16)]);
    assert_eq!(b.count(OpKind::Extract), 4);
    assert_eq!(b.count(OpKind::Concat), 1);
}

#[test]
fn a_reorder_of_a_known_value_is_a_known_value() {
    use super::super::eval::OPTS;
    use super::super::{Cx, name::Layouts};
    use crate::fold::Fold;
    use std::cell::Cell;
    for (n, block) in [(6u32, 4u32), (8, 1), (10, 3), (16, 8), (9, 20)] {
        let idx = Cell::new(0);
        let ex = one_out(&[], (n, false, false), |m, _, ty| {
            let cty = m.bits(n, false, false);
            let c = m.konst(cty, &format!("{:x}", 0x2b5u128 & ((1u128 << n) - 1)));
            let r = m.expr(Expr::Reorder {
                a: c,
                block,
                ty,
                span: span(),
            });
            idx.set(r);
            r
        });
        let md = &ex.modules[0];
        let mut ir = craft_word::WordIr::new();
        let wm = ir.add_module("t").unwrap();
        let mut fold = Fold::default();
        let mut diags = Vec::new();
        let layouts = Layouts::new(&ex);
        let cx = Cx {
            ex: &ex,
            md,
            ir: &mut ir,
            m: wm,
            fold: &mut fold,
            diags: &mut diags,
            opts: &OPTS,
            layouts: &layouts,
            known: std::collections::BTreeMap::new(),
            known_expr: std::collections::BTreeMap::new(),
            roots: std::collections::BTreeMap::new(),
            kept: std::collections::BTreeSet::new(),
            x_reads: 0,
            array_casts: Vec::new(),
            mems: crate::lower::memory::Mems::default(),
        };
        let k = super::super::expr::support::kval(&cx, idx.get())
            .unwrap()
            .expect("a known value");
        let v = 0x2b5u128 & ((1 << n) - 1);
        assert_eq!(
            (k.width, k.bits),
            (n, streamed(v, n, block)),
            "n={n} block={block}"
        );
    }
}

/// The sum of the offsets of a chain of selects never wraps, at the widest terms that
/// `relative_offset` can give: a computed offset of `w` bits has a magnitude below
/// `2^(w - 1)`, and a chain adds several of them to constants. The offsets below are the largest
/// of 90 bits (a 64-bit start); the sum, the suffix sums that are the extents and the bias are
/// compared with exact integer arithmetic.
#[test]
fn composed_offsets_do_not_wrap_at_the_widest_terms() {
    use craft_word::{OpSpec, SrcSpan, WordIr};

    use super::super::Cx;
    use super::{Off, Step, compose};
    use crate::fold::Fold;

    let ex = one_out(&[], (4, false, false), |m, _, ty| m.konst(ty, "3"));
    let mut ir = WordIr::new();
    let m = ir.add_module("t").unwrap();
    let sp = SrcSpan {
        file: "f.sv",
        start: 0,
        end: 0,
    };
    let input = |ir: &mut WordIr, name: &str| {
        let op = ir
            .add_op(m, OpSpec::Input { name, width: 90 }, None, Some(sp))
            .unwrap();
        craft_word::ValueId::new(ir.op_results(op).start)
    };
    let (a, b, c) = (
        input(&mut ir, "a"),
        input(&mut ir, "b"),
        input(&mut ir, "c"),
    );
    let (mut fold, mut diags) = (Fold::default(), Vec::new());
    let layouts = crate::lower::name::Layouts::new(&ex);
    let span = &ex.modules[0].span;
    let far = 1i128 << 40;
    let bias = 1u32 << 24;
    let composed = {
        let mut cx = Cx {
            ex: &ex,
            md: &ex.modules[0],
            ir: &mut ir,
            m,
            fold: &mut fold,
            diags: &mut diags,
            opts: &OPTS,
            layouts: &layouts,
            known: std::collections::BTreeMap::new(),
            known_expr: std::collections::BTreeMap::new(),
            roots: std::collections::BTreeMap::new(),
            kept: std::collections::BTreeSet::new(),
            x_reads: 0,
            array_casts: Vec::new(),
            mems: crate::lower::memory::Mems::default(),
        };
        let step = |off| Step { off, len: 8 };
        let steps = [
            step(Off::Val(a)),
            step(Off::Const(far)),
            step(Off::Val(b)),
            step(Off::Val(c)),
        ];
        compose(&mut cx, &steps, (4, bias), span).unwrap()
    };
    // The offset, and the extents: the values below the window, lowest first.
    assert_eq!(composed.extents.len(), 3);
    let mut outs = vec![("offset".to_owned(), composed.offset)];
    for (k, e) in composed.extents.iter().enumerate() {
        outs.push((format!("d{k}"), e.d));
    }
    for (name, value) in &outs {
        ir.add_op(
            m,
            OpSpec::Output {
                name,
                value: *value,
            },
            None,
            None,
        )
        .unwrap();
    }
    let w = ir.value_width(composed.offset);
    assert!(w >= 90 + 3, "{w} bits for a sum of five terms of 90 bits");
    let built = Built {
        ir,
        m,
        reads: Vec::new(),
        diags: Vec::new(),
    };
    let top = (1i128 << 89) - 1;
    for (va, vb, vc) in [
        (top, top, top),
        (-top, -top, -top),
        (top, -top, top),
        (-top, top, -top),
    ] {
        let raw = |v: i128| v.cast_unsigned() & ((1u128 << 90) - 1);
        let out = eval(
            &built,
            &[("a", raw(va)), ("b", raw(vb)), ("c", raw(vc))],
            Dc::Zero,
        );
        // The window sits above step 3 (offset c), step 2 (b) and step 1 (the constant).
        let want = [
            ("offset", va + far + vb + vc + i128::from(bias)),
            ("d0", far + vb + vc),
            ("d1", vb + vc),
            ("d2", vc),
        ];
        for (name, want) in want {
            assert_eq!(signed(out[name], w), want, "{name}: a={va} b={vb} c={vc}");
        }
    }
}

/// Table 11-4 of IEEE 1800-2023, clause 11.4.3, written from the standard and not from the
/// lowering: `base` and `exp` are the values (signed ones negative), `None` is x. The result
/// is wrapped to `w` bits by the caller.
fn naive_pow(base: i128, exp: u32) -> i128 {
    let mut r: i128 = 1;
    for _ in 0..exp {
        r = r.wrapping_mul(base);
    }
    r
}

/// The same by square and multiply, for the exponents that are too large to count.
fn big_pow(base: i128, mut e: u128) -> i128 {
    let (mut r, mut sq) = (1i128, base);
    while e > 0 {
        if e & 1 == 1 {
            r = r.wrapping_mul(sq);
        }
        sq = sq.wrapping_mul(sq);
        e >>= 1;
    }
    r
}

/// Table 11-4 as a function.
fn table_11_4(base: i128, exp: i128) -> Option<i128> {
    if base == 1 {
        return Some(1);
    }
    if base == -1 {
        return Some(if exp % 2 == 0 { 1 } else { -1 });
    }
    if base == 0 {
        return match exp {
            e if e < 0 => None,
            0 => Some(1),
            _ => Some(0),
        };
    }
    // |base| > 1
    match exp {
        e if e < 0 => Some(0),
        0 => Some(1),
        e => Some(if e <= 64 {
            naive_pow(base, e as u32)
        } else {
            big_pow(base, e as u128)
        }),
    }
}

/// The value of the `w`-bit pattern `bits`, signed or not.
fn val_of(bits: u128, w: u32, signed: bool) -> i128 {
    if signed && (bits >> (w - 1)) & 1 == 1 {
        bits as i128 - (1i128 << w)
    } else {
        bits as i128
    }
}

/// Every base and exponent of the given widths against Table 11-4.
fn sweep_pow((wb, sb, four): Ty, (we, se, four_e): Ty) -> Built {
    let ex = binary(BinOp::Pow, (wb, sb, four), (we, se, four_e), (wb, sb, four));
    let b = lower_ok(&ex);
    let mask = (1u128 << wb) - 1;
    for a in 0..(1u128 << wb) {
        for e in 0..(1u128 << we) {
            let want = table_11_4(val_of(a, wb, sb), val_of(e, we, se));
            for dc in [Dc::Zero, Dc::Ones] {
                let got = run(&b, &[("a", a), ("b", e)], dc);
                let exp = match want {
                    Some(v) => v as u128 & mask,
                    None if four && dc == Dc::Ones => mask,
                    None => 0,
                };
                assert_eq!(
                    got, exp,
                    "wb={wb} sb={sb} four={four} we={we} se={se}: {a} ** {e}"
                );
            }
        }
    }
    b
}

#[test]
fn pow_computed_exponent_sweeps_table_11_4() {
    for (wb, we) in [
        (1, 1),
        (1, 3),
        (2, 2),
        (3, 3),
        (3, 4),
        (4, 1),
        (4, 2),
        (4, 4),
    ] {
        for sb in [false, true] {
            for se in [false, true] {
                for four in [false, true] {
                    for four_e in [false, true] {
                        sweep_pow((wb, sb, four), (we, se, four_e));
                    }
                }
            }
        }
    }
    // The widest exponent that is unrolled.
    for se in [false, true] {
        sweep_pow((3, true, true), (8, se, true));
        sweep_pow((2, false, false), (8, se, false));
    }
}

#[test]
fn pow_computed_exponent_costs_at_most_two_k_minus_one_multipliers() {
    // (base width, exponent width, exponent signed, multipliers): `K = max(w - 2, clog2 w)`
    // squarings and products for the low bits and one product for the collapsed high bits.
    for (wb, we, se, muls) in [
        (4, 1, false, 0usize),
        (4, 2, false, 2),
        (4, 4, false, 3),
        (4, 8, false, 3),
        (4, 32, false, 3),
        (4, 2, true, 0),
        (4, 4, true, 3),
        (4, 32, true, 3),
        (8, 32, false, 11),
        (8, 32, true, 11),
        (1, 32, false, 0),
        (2, 32, true, 1),
    ] {
        let ex = binary(
            BinOp::Pow,
            (wb, false, false),
            (we, se, false),
            (wb, false, false),
        );
        let b = lower_ok(&ex);
        assert_eq!(
            b.count(OpKind::Mul),
            muls,
            "wb={wb} we={we} se={se}\n{}",
            b.text()
        );
    }
}

#[test]
fn a_base_squared_k_times_is_its_lowest_bit_from_k_up() {
    // The identity that the collapse of the high exponent bits relies on, by repeated
    // squaring of every base: `a^(2^k) mod 2^w == a & 1` for `k >= K`.
    for w in 1..=8u32 {
        let m = (1u128 << w) - 1;
        for a in 0..=m {
            let mut p = a;
            for k in 0..=40u32 {
                if k >= pow_collapse_bit(w) {
                    assert_eq!(p, a & 1, "w={w} a={a} k={k}");
                }
                p = (p * p) & m;
            }
        }
    }
    // And `K` is needed: one below it the identity fails for some base (for w >= 3).
    for w in 3..=8u32 {
        let k = pow_collapse_bit(w) - 1;
        let m = (1u128 << w) - 1;
        let bad = (0..=m).any(|a| {
            let mut p = a;
            for _ in 0..k {
                p = (p * p) & m;
            }
            p != a & 1
        });
        assert!(bad, "w={w}: K={} is not minimal", k + 1);
    }
}

#[test]
fn the_reference_power_for_large_exponents_matches_the_definition() {
    for base in [-7i128, -2, 2, 3, 5, 12, 15] {
        for e in 0..700u32 {
            assert_eq!(
                big_pow(base, u128::from(e)),
                naive_pow(base, e),
                "{base} ** {e}"
            );
        }
    }
}

/// Every base against a list of 32-bit exponents, for exponents too wide to sweep.
#[test]
fn pow_of_a_wide_exponent_follows_table_11_4() {
    let exps: Vec<u128> = {
        let mut v: Vec<u128> = (0..40).collect();
        for k in 5..32 {
            v.extend([1u128 << k, (1u128 << k) - 1, (1u128 << k) + 1]);
        }
        v.extend([
            0xffff_ffff,
            0xffff_fffe,
            0x8000_0000,
            0x7fff_ffff,
            0xdead_beef,
        ]);
        v
    };
    for (wb, sb, four) in [
        (1, false, false),
        (1, true, true),
        (2, true, false),
        (3, false, false),
        (3, true, true),
        (4, true, false),
        (5, false, false),
        (6, true, false),
    ] {
        for se in [false, true] {
            let b = lower_ok(&binary(
                BinOp::Pow,
                (wb, sb, four),
                (32, se, false),
                (wb, sb, four),
            ));
            let mask = (1u128 << wb) - 1;
            for a in 0..=mask {
                for &e in &exps {
                    let want = table_11_4(val_of(a, wb, sb), val_of(e, 32, se));
                    for dc in [Dc::Zero, Dc::Ones] {
                        let got = run(&b, &[("a", a), ("b", e)], dc);
                        let exp = match want {
                            Some(v) => v as u128 & mask,
                            None if four && dc == Dc::Ones => mask,
                            None => 0,
                        };
                        assert_eq!(got, exp, "wb={wb} sb={sb} se={se}: {a} ** {e:#x}");
                    }
                }
            }
        }
    }
}

#[test]
fn pow_of_the_constant_base_two_follows_table_11_4() {
    // Base 2 with a signed or unsigned exponent of any width is a shift, `sign ? 0 : 1 << e`
    // for a signed exponent.
    for (wy, we) in [(4, 3), (4, 4), (8, 8), (8, 32), (2, 32)] {
        for se in [false, true] {
            for sy in [false, true] {
                let ex = one_out(&[("e", (we, se, false))], (wy, sy, false), |m, v, ty| {
                    let two = m.konst(ty, "2");
                    let e = m.refv(v[0]);
                    bin(m, BinOp::Pow, two, e, ty)
                });
                let b = lower_ok(&ex);
                assert_eq!(b.count(OpKind::Mul), 0, "{}", b.text());
                let mask = (1u128 << wy) - 1;
                let es: Vec<u128> = if we <= 8 {
                    (0..1u128 << we).collect()
                } else {
                    vec![
                        0,
                        1,
                        2,
                        3,
                        7,
                        8,
                        31,
                        32,
                        33,
                        0x7fff_ffff,
                        0x8000_0000,
                        0xffff_ffff,
                    ]
                };
                for e in es {
                    let base = val_of(2 & mask, wy, sy);
                    let want = table_11_4(base, val_of(e, we, se)).unwrap_or(0) as u128 & mask;
                    assert_eq!(
                        run(&b, &[("e", e)], Dc::Zero),
                        want,
                        "wy={wy} sy={sy} we={we} se={se}: 2 ** {e:#x}"
                    );
                }
            }
        }
    }
}

#[test]
fn pow_of_a_constant_base_and_a_constant_exponent_folds_and_follows_table_11_4() {
    let exps: [i128; 18] = [
        -70, -3, -2, -1, 0, 1, 2, 3, 4, 5, 7, 8, 31, 33, 63, 64, 100, 255,
    ];
    for w in 1..=4u32 {
        for sb in [false, true] {
            for four in [false, true] {
                for a in 0..(1u128 << w) {
                    for se in [false, true] {
                        for e in exps {
                            if e < 0 && !se {
                                continue;
                            }
                            // The exponent as a literal, and as a sum of two literals that
                            // only the ops above it make a constant.
                            for sum in [false, true] {
                                let ex = one_out(&[], (w, sb, four), |m, _, ty| {
                                    let tb = m.bits(w, sb, four);
                                    let base = m.konst(tb, &format!("{a:x}"));
                                    let te = m.bits(32, se, false);
                                    let lit = |m: &mut ModBuilder<'_>, v: i128| {
                                        m.konst(te, &format!("{:x}", v as u32))
                                    };
                                    let ex = if sum {
                                        let (x, y) = (lit(m, e - 1), lit(m, 1));
                                        bin(m, BinOp::Add, x, y, te)
                                    } else {
                                        lit(m, e)
                                    };
                                    bin(m, BinOp::Pow, base, ex, ty)
                                });
                                let b = lower_ok(&ex);
                                if e >= 0 {
                                    assert_eq!(b.count(OpKind::Mul), 0, "{}", b.text());
                                }
                                let mask = (1u128 << w) - 1;
                                let want = table_11_4(val_of(a, w, sb), e);
                                for dc in [Dc::Zero, Dc::Ones] {
                                    let exp = match want {
                                        Some(v) => v as u128 & mask,
                                        None if four && dc == Dc::Ones => mask,
                                        None => 0,
                                    };
                                    assert_eq!(
                                        run(&b, &[], dc),
                                        exp,
                                        "w={w} sb={sb} four={four} se={se} sum={sum}: {a} ** {e}"
                                    );
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn pow_of_a_zero_extended_exponent_uses_the_narrow_width() {
    // `2'(x) ** (32-bit zero-extension)`: the exponent is 32 bits wide but has 2 bits.
    let ex = one_out(
        &[("a", (4, false, false)), ("n", (2, false, false))],
        (4, false, false),
        |m, v, ty| {
            let a = m.refv(v[0]);
            let n = m.refv(v[1]);
            let t32 = m.bits(32, true, false);
            let wide = m.expr(Expr::Conv {
                kind: ConvKind::Resize,
                a: n,
                ty: t32,
                span: span(),
            });
            bin(m, BinOp::Pow, a, wide, ty)
        },
    );
    let b = lower_ok(&ex);
    for a in 0..16u128 {
        for n in 0..4u128 {
            let want = table_11_4(a as i128, n as i128).unwrap_or(0) as u128 & 0xf;
            assert_eq!(run(&b, &[("a", a), ("n", n)], Dc::Zero), want, "{a} ** {n}");
        }
    }
}
