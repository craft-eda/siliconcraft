//! Tests of the reference evaluator.
//!
//! Widths up to 128 bits take their expected values from `u128` and `i128` arithmetic;
//! 130 bits take hand-written cases.

#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss,
    clippy::unwrap_used,
    clippy::many_single_char_names,
    clippy::similar_names,
    clippy::too_many_lines,
    clippy::cloned_ref_to_slice_refs,
    clippy::match_same_arms,
    reason = "test arithmetic against u128 and i128, with operands a, b and c"
)]

use num_bigint::{BigInt, BigUint};

use crate::{
    Bits, Evaluator, OpId, OpKind, OpSpec, Pred, Reset, ResetKind, Val, ValueId, WModuleId, WordIr,
    clock_gate_next, eval_comb, latch_next, refines, reg_next,
};

const WIDTHS: [u32; 4] = [1, 7, 64, 65];

fn mask(w: u32) -> u128 {
    if w >= 128 {
        u128::MAX
    } else {
        (1u128 << w) - 1
    }
}

fn sx(v: u128, w: u32) -> i128 {
    if w < 128 && v >> (w - 1) & 1 == 1 {
        (v | !mask(w)) as i128
    } else {
        v as i128
    }
}

/// `v` in `w` bits; `w` up to 130, bits above 128 from `hi`.
fn bits_hi(w: u32, v: u128, hi: u32) -> Bits {
    let mut words: Vec<u32> = (0..4).map(|i| (v >> (32 * i)) as u32).collect();
    words.push(hi);
    words.truncate((w as usize).div_ceil(32));
    Bits::from_words(w, &words).unwrap()
}

fn bits(w: u32, v: u128) -> Bits {
    bits_hi(w, v & mask(w), 0)
}

/// The low 128 bits and the bits above.
fn split(b: &Bits) -> (u128, u32) {
    let mut v = 0u128;
    for (i, wd) in b.words().iter().take(4).enumerate() {
        v |= u128::from(*wd) << (32 * i);
    }
    (v, b.words().get(4).copied().unwrap_or(0))
}

fn num(b: &Bits) -> u128 {
    split(b).0
}

/// The sample values of a width.
fn samples(w: u32) -> Vec<u128> {
    let m = mask(w);
    let mut v: Vec<u128> = [
        0,
        1,
        2,
        3,
        m,
        1 << (w - 1),
        m >> 1,
        0x5555_5555_5555_5555_5555_5555_5555_5555 & m,
        0x0123_4567_89ab_cdef_fedc_ba98_7654_3210,
    ]
    .iter()
    .map(|x| x & m)
    .collect();
    v.sort_unstable();
    v.dedup();
    v
}

fn value(ir: &WordIr, op: OpId) -> ValueId {
    ValueId::new(ir.op_results(op).start)
}

/// A module with inputs of the given widths, one op made by `f` and an output of it.
struct One {
    ir: WordIr,
    m: WModuleId,
    ins: Vec<ValueId>,
    out: ValueId,
}

impl One {
    fn new(ws: &[u32], f: impl FnOnce(&mut WordIr, WModuleId, &[ValueId]) -> ValueId) -> One {
        let mut ir = WordIr::new();
        let m = ir.add_module("top").unwrap();
        let ins: Vec<ValueId> = ws
            .iter()
            .enumerate()
            .map(|(i, w)| {
                let name = format!("i{i}");
                let op = ir
                    .add_op(
                        m,
                        OpSpec::Input {
                            name: &name,
                            width: *w,
                        },
                        None,
                        None,
                    )
                    .unwrap();
                value(&ir, op)
            })
            .collect();
        let out = f(&mut ir, m, &ins);
        ir.add_op(
            m,
            OpSpec::Output {
                name: "y",
                value: out,
            },
            None,
            None,
        )
        .unwrap();
        One { ir, m, ins, out }
    }

    fn op(ws: &[u32], spec: impl FnOnce(&[ValueId]) -> OpSpec<'static>) -> One {
        One::new(ws, |ir, m, ins| {
            let op = ir.add_op(m, spec(ins), None, None).unwrap();
            value(ir, op)
        })
    }

    fn eval(&self, args: &[Bits]) -> Val {
        let free: Vec<(ValueId, Bits)> =
            self.ins.iter().copied().zip(args.iter().cloned()).collect();
        let vals = eval_comb(&self.ir, self.m, &free).unwrap();
        vals.into_iter().find(|(v, _)| *v == self.out).unwrap().1
    }
}

/// A binary op of `kind`.
fn binary(kind: OpKind, w: u32) -> One {
    One::new(&[w, w], |ir, m, ins| {
        let op = ir
            .add_op(m, OpSpec::Nary { kind, args: ins }, None, None)
            .unwrap();
        value(ir, op)
    })
}

fn unary(kind: OpKind, w: u32) -> One {
    One::new(&[w], |ir, m, ins| {
        let op = ir
            .add_op(m, OpSpec::Nary { kind, args: ins }, None, None)
            .unwrap();
        value(ir, op)
    })
}

/// Asserts a value with every bit cared about.
fn assert_known(v: &Val, want: &Bits, what: &str) {
    assert!(v.is_known(), "{what}: care {:?}", v.care);
    assert_eq!(&v.bits, want, "{what}");
}

fn assert_dont_care(v: &Val, what: &str) {
    assert_eq!(num(&v.care), 0, "{what}: care {:?}", v.care);
    assert_eq!(split(&v.care).1, 0, "{what}");
    assert_eq!(num(&v.bits), 0, "{what}: don't-care bits are 0");
}

fn reference(kind: OpKind, a: u128, b: u128, w: u32) -> Option<u128> {
    let m = mask(w);
    let (x, y) = (sx(a, w), sx(b, w));
    Some(match kind {
        OpKind::Add => a.wrapping_add(b) & m,
        OpKind::Sub => a.wrapping_sub(b) & m,
        OpKind::Mul => a.wrapping_mul(b) & m,
        OpKind::DivU if b != 0 => a / b,
        OpKind::ModU if b != 0 => a % b,
        OpKind::DivS if b != 0 => x.wrapping_div(y) as u128 & m,
        OpKind::ModS if b != 0 => x.wrapping_rem(y) as u128 & m,
        OpKind::And => a & b,
        OpKind::Or => a | b,
        OpKind::Xor => a ^ b,
        OpKind::Shl => {
            if b >= u128::from(w) {
                0
            } else {
                (a << b) & m
            }
        }
        OpKind::ShrU => {
            if b >= u128::from(w) {
                0
            } else {
                a >> b
            }
        }
        OpKind::ShrS => (x >> b.min(u128::from(w - 1)).min(127)) as u128 & m,
        _ => return None,
    })
}

#[test]
fn binary_ops_match_u128_reference() {
    use OpKind::*;
    for kind in [
        Add, Sub, Mul, DivU, DivS, ModU, ModS, And, Or, Xor, Shl, ShrU, ShrS,
    ] {
        for w in WIDTHS {
            let one = binary(kind, w);
            let mut amounts = samples(w);
            amounts
                .extend([u128::from(w) - 1, u128::from(w), u128::from(w) + 1].map(|s| s & mask(w)));
            for a in samples(w) {
                for b in &amounts {
                    let got = one.eval(&[bits(w, a), bits(w, *b)]);
                    let what = format!("{} {a:#x} {b:#x} at {w}", kind.name());
                    match reference(kind, a, *b, w) {
                        Some(r) => assert_known(&got, &bits(w, r), &what),
                        None => assert_dont_care(&got, &what),
                    }
                }
            }
        }
    }
}

#[test]
fn unary_ops_match_u128_reference() {
    use OpKind::*;
    for w in WIDTHS {
        for a in samples(w) {
            let m = mask(w);
            let cases = [
                (Neg, a.wrapping_neg() & m, w),
                (Not, !a & m, w),
                (AndR, u128::from(a == m), 1),
                (OrR, u128::from(a != 0), 1),
                (XorR, u128::from(a.count_ones() % 2), 1),
            ];
            for (kind, want, rw) in cases {
                let got = unary(kind, w).eval(&[bits(w, a)]);
                assert_known(
                    &got,
                    &bits(rw, want),
                    &format!("{} {a:#x} at {w}", kind.name()),
                );
            }
        }
    }
}

#[test]
fn variadic_add_and_logic() {
    for w in WIDTHS {
        let m = mask(w);
        for kind in [OpKind::Add, OpKind::And, OpKind::Or, OpKind::Xor] {
            let one = One::new(&[w, w, w], |ir, md, ins| {
                let op = ir
                    .add_op(md, OpSpec::Nary { kind, args: ins }, None, None)
                    .unwrap();
                value(ir, op)
            });
            let (a, b, c) = (m, 1 & m, (m >> 1) | 1);
            let want = match kind {
                OpKind::Add => a.wrapping_add(b).wrapping_add(c) & m,
                OpKind::And => a & b & c,
                OpKind::Or => a | b | c,
                _ => a ^ b ^ c,
            };
            let got = one.eval(&[bits(w, a), bits(w, b), bits(w, c)]);
            assert_known(&got, &bits(w, want), kind.name());
        }
    }
}

#[test]
fn wide_arithmetic_wraps() {
    let w = 130;
    let max = bits_hi(w, u128::MAX, 3);
    let one = bits(w, 1);
    let zero = bits(w, 0);
    let add = binary(OpKind::Add, w);
    assert_known(&add.eval(&[max.clone(), one.clone()]), &zero, "max + 1");
    let sub = binary(OpKind::Sub, w);
    assert_known(&sub.eval(&[zero.clone(), one.clone()]), &max, "0 - 1");
    let mul = binary(OpKind::Mul, w);
    // 2^65 * 2^64 = 2^129, and 2^129 * 2 wraps to 0.
    let p129 = bits_hi(w, 0, 2);
    assert_known(
        &mul.eval(&[bits(w, 1 << 65), bits(w, 1 << 64)]),
        &p129,
        "2^65 * 2^64",
    );
    assert_known(&mul.eval(&[p129.clone(), bits(w, 2)]), &zero, "2^129 * 2");
    let divu = binary(OpKind::DivU, w);
    assert_known(
        &divu.eval(&[p129.clone(), bits(w, 1 << 64)]),
        &bits(w, 1 << 65),
        "2^129 / 2^64",
    );
    let mods = binary(OpKind::ModS, w);
    // -7 mods 2 = -1: the remainder takes the sign of the dividend.
    let minus = |v: u128| {
        let neg = binary(OpKind::Sub, w);
        neg.eval(&[zero.clone(), bits(w, v)]).bits
    };
    assert_known(&mods.eval(&[minus(7), bits(w, 2)]), &minus(1), "-7 mods 2");
    let divs = binary(OpKind::DivS, w);
    assert_known(&divs.eval(&[minus(7), bits(w, 2)]), &minus(3), "-7 divs 2");
    let neg = unary(OpKind::Neg, w);
    assert_known(&neg.eval(&[one.clone()]), &max, "neg 1");
    let not = unary(OpKind::Not, w);
    assert_known(&not.eval(&[zero.clone()]), &max, "not 0");
    let andr = unary(OpKind::AndR, w);
    assert_known(&andr.eval(&[max.clone()]), &bits(1, 1), "and_r max");
    assert_known(&andr.eval(&[p129.clone()]), &bits(1, 0), "and_r 2^129");
    let xorr = unary(OpKind::XorR, w);
    assert_known(&xorr.eval(&[p129]), &bits(1, 1), "xor_r 2^129");
}

#[test]
fn div_by_zero_is_dont_care() {
    for w in [1, 7, 64, 65, 130] {
        for kind in [OpKind::DivU, OpKind::DivS, OpKind::ModU, OpKind::ModS] {
            let one = binary(kind, w);
            for a in [0, 1, mask(w.min(128))] {
                let got = one.eval(&[bits(w, a), bits(w, 0)]);
                assert_dont_care(&got, &format!("{} {a:#x} by 0 at {w}", kind.name()));
                assert_eq!(got.care.width(), w);
            }
        }
    }
}

#[test]
fn divs_min_by_minus_one_wraps() {
    for w in [1, 7, 64, 65, 130] {
        let (min, minus_one) = if w == 130 {
            (bits_hi(w, 0, 2), bits_hi(w, u128::MAX, 3))
        } else {
            (bits(w, 1 << (w - 1)), bits(w, mask(w)))
        };
        let divs = binary(OpKind::DivS, w);
        assert_known(
            &divs.eval(&[min.clone(), minus_one.clone()]),
            &min,
            &format!("divs at {w}"),
        );
        let mods = binary(OpKind::ModS, w);
        assert_known(
            &mods.eval(&[min, minus_one]),
            &bits(w, 0),
            &format!("mods at {w}"),
        );
    }
}

#[test]
fn shift_at_width_is_zero() {
    for w in [1, 7, 64, 65, 130] {
        let x = if w == 130 {
            bits_hi(w, u128::MAX, 3)
        } else {
            bits(w, mask(w))
        };
        for kind in [OpKind::Shl, OpKind::ShrU] {
            let one = binary(kind, w);
            for by in [u128::from(w), u128::from(w) + 1] {
                // At width 1 an amount of 2 does not fit; it wraps to 0 and is no case here.
                if w == 1 && by > 1 {
                    continue;
                }
                let got = one.eval(&[x.clone(), bits(w, by)]);
                assert_known(
                    &got,
                    &bits(w, 0),
                    &format!("{} by {by} at {w}", kind.name()),
                );
            }
            if w > 1 {
                let got = one.eval(&[x.clone(), bits(w, mask(w.min(128)))]);
                assert_known(&got, &bits(w, 0), &format!("{} by max at {w}", kind.name()));
            }
        }
    }
    // A wide shift by less than the width.
    let shl = binary(OpKind::Shl, 130);
    assert_known(
        &shl.eval(&[bits(130, 1), bits(130, 129)]),
        &bits_hi(130, 0, 2),
        "1 << 129",
    );
}

#[test]
fn shrs_sign_fill() {
    for w in [1, 7, 64, 65, 130] {
        let (neg, ones) = if w == 130 {
            (bits_hi(w, 0, 2), bits_hi(w, u128::MAX, 3))
        } else {
            (bits(w, 1 << (w - 1)), bits(w, mask(w)))
        };
        let shrs = binary(OpKind::ShrS, w);
        // At and above the width the result is the sign fill.
        let mut amounts = vec![u128::from(w)];
        if w > 1 {
            amounts.push(u128::from(w) + 1);
        }
        for by in amounts {
            assert_known(
                &shrs.eval(&[neg.clone(), bits(w, by)]),
                &ones,
                &format!("neg by {by} at {w}"),
            );
            let pos = bits(w, u128::from(w > 1));
            assert_known(
                &shrs.eval(&[pos, bits(w, by)]),
                &bits(w, 0),
                &format!("pos by {by} at {w}"),
            );
        }
        if w > 1 {
            // By width - 1 every bit is the sign.
            let by = bits(w, u128::from(w) - 1);
            assert_known(
                &shrs.eval(&[neg.clone(), by]),
                &ones,
                &format!("neg by w-1 at {w}"),
            );
        }
    }
    // 0b1000_0000 >> 3 = 0b1111_0000 at 8 bits.
    let shrs = binary(OpKind::ShrS, 8);
    assert_known(
        &shrs.eval(&[bits(8, 0x80), bits(8, 3)]),
        &bits(8, 0xf0),
        "0x80 >> 3",
    );
}

#[test]
fn icmp_all_predicates() {
    let preds = [
        Pred::Eq,
        Pred::Ne,
        Pred::Ult,
        Pred::Ule,
        Pred::Ugt,
        Pred::Uge,
        Pred::Slt,
        Pred::Sle,
        Pred::Sgt,
        Pred::Sge,
    ];
    for w in WIDTHS {
        for pred in preds {
            let one = One::op(&[w, w], |ins| OpSpec::Icmp {
                pred,
                a: ins[0],
                b: ins[1],
            });
            for a in samples(w) {
                for b in samples(w) {
                    let (x, y) = (sx(a, w), sx(b, w));
                    let want = match pred {
                        Pred::Eq => a == b,
                        Pred::Ne => a != b,
                        Pred::Ult => a < b,
                        Pred::Ule => a <= b,
                        Pred::Ugt => a > b,
                        Pred::Uge => a >= b,
                        Pred::Slt => x < y,
                        Pred::Sle => x <= y,
                        Pred::Sgt => x > y,
                        Pred::Sge => x >= y,
                    };
                    let got = one.eval(&[bits(w, a), bits(w, b)]);
                    assert_known(
                        &got,
                        &bits(1, u128::from(want)),
                        &format!("{pred:?} {a:#x} {b:#x} at {w}"),
                    );
                }
            }
        }
    }
    // At 130 bits: -1 is signed less than 1 and unsigned greater.
    let minus_one = bits_hi(130, u128::MAX, 3);
    for (pred, want) in [
        (Pred::Slt, 1),
        (Pred::Ugt, 1),
        (Pred::Sge, 0),
        (Pred::Eq, 0),
    ] {
        let one = One::op(&[130, 130], |ins| OpSpec::Icmp {
            pred,
            a: ins[0],
            b: ins[1],
        });
        assert_known(
            &one.eval(&[minus_one.clone(), bits(130, 1)]),
            &bits(1, want),
            &format!("{pred:?}"),
        );
    }
}

#[test]
fn bit_ops_move_bits() {
    for w in WIDTHS {
        let m = mask(w);
        let a = 0x0123_4567_89ab_cdef_fedc_ba98_7654_3210 & m;
        if w > 1 {
            let slice = One::op(&[w], |ins| OpSpec::Slice {
                a: ins[0],
                low: 1,
                width: w - 1,
            });
            assert_known(
                &slice.eval(&[bits(w, a)]),
                &bits(w - 1, a >> 1),
                &format!("slice at {w}"),
            );
        }
        let cat = One::new(&[w, 3], |ir, md, ins| {
            let op = ir
                .add_op(
                    md,
                    OpSpec::Nary {
                        kind: OpKind::Concat,
                        args: ins,
                    },
                    None,
                    None,
                )
                .unwrap();
            value(ir, op)
        });
        let got = cat.eval(&[bits(w, a), bits(3, 0b101)]);
        let want = if w + 3 > 128 {
            bits_hi(w + 3, (a << 3) | 0b101, (a >> 125) as u32)
        } else {
            bits(w + 3, (a << 3) | 0b101)
        };
        assert_known(&got, &want, &format!("concat at {w}"));
        let rep = One::op(&[w], |ins| OpSpec::Replicate {
            a: ins[0],
            count: 2,
        });
        let want = if 2 * w > 128 {
            bits_hi(2 * w, (a << w) | a, (a >> (128 - w)) as u32)
        } else {
            bits(2 * w, (a << w) | a)
        };
        assert_known(
            &rep.eval(&[bits(w, a)]),
            &want,
            &format!("replicate at {w}"),
        );
        let neg = 1u128 << (w - 1);
        let zext = One::op(&[w], |ins| OpSpec::Ext {
            kind: OpKind::Zext,
            a: ins[0],
            width: w + 1,
        });
        assert_known(
            &zext.eval(&[bits(w, neg)]),
            &bits(w + 1, neg),
            &format!("zext at {w}"),
        );
        let sext = One::op(&[w], |ins| OpSpec::Ext {
            kind: OpKind::Sext,
            a: ins[0],
            width: w + 1,
        });
        assert_known(
            &sext.eval(&[bits(w, neg)]),
            &bits(w + 1, neg | (1 << w)),
            &format!("sext at {w}"),
        );
        let mux = One::op(&[1, w, w], |ins| OpSpec::Mux {
            sel: ins[0],
            t: ins[1],
            f: ins[2],
        });
        assert_known(
            &mux.eval(&[bits(1, 1), bits(w, a), bits(w, 0)]),
            &bits(w, a),
            "mux 1",
        );
        assert_known(
            &mux.eval(&[bits(1, 0), bits(w, a), bits(w, 0)]),
            &bits(w, 0),
            "mux 0",
        );
    }
    // Sign extension to 130 bits.
    let sext = One::op(&[65], |ins| OpSpec::Ext {
        kind: OpKind::Sext,
        a: ins[0],
        width: 130,
    });
    assert_known(
        &sext.eval(&[bits(65, 1 << 64)]),
        &bits_hi(130, u128::MAX << 64, 3),
        "sext 130",
    );
}

#[test]
fn onehot_violation_is_dont_care() {
    for w in WIDTHS {
        let one = One::new(&[3, w, w, w], |ir, md, ins| {
            let op = ir
                .add_op(
                    md,
                    OpSpec::OnehotMux {
                        sel: ins[0],
                        data: &ins[1..],
                    },
                    None,
                    None,
                )
                .unwrap();
            value(ir, op)
        });
        let data = [bits(w, 1), bits(w, mask(w)), bits(w, 0)];
        for (sel, want) in [
            (0b001, Some(0)),
            (0b010, Some(1)),
            (0b100, Some(2)),
            (0, None),
            (0b011, None),
            (0b111, None),
        ] {
            let mut args = vec![bits(3, sel)];
            args.extend(data.iter().cloned());
            let got = one.eval(&args);
            match want {
                Some(i) => assert_known(&got, &data[i], &format!("sel {sel:#b} at {w}")),
                None => assert_dont_care(&got, &format!("sel {sel:#b} at {w}")),
            }
        }
    }
}

#[test]
fn dontcare_is_all_dont_care_and_propagates() {
    let w = 8;
    // `dontcare` alone.
    let dc = One::new(&[], |ir, md, _| {
        let op = ir
            .add_op(md, OpSpec::DontCare { width: w }, None, None)
            .unwrap();
        value(ir, op)
    });
    assert_dont_care(&dc.eval(&[]), "dontcare");
    // `op(x, dontcare)` for an op of `kind`.
    let with_dc = |kind: OpKind| {
        One::new(&[w], move |ir, md, ins| {
            let d = ir
                .add_op(md, OpSpec::DontCare { width: w }, None, None)
                .unwrap();
            let args = [ins[0], value(ir, d)];
            let op = ir
                .add_op(md, OpSpec::Nary { kind, args: &args }, None, None)
                .unwrap();
            value(ir, op)
        })
    };
    // A known 0 decides `and`, a known 1 decides `or`.
    let and = with_dc(OpKind::And).eval(&[bits(w, 0x0f)]);
    assert_eq!((num(&and.bits), num(&and.care)), (0, 0xf0));
    let or = with_dc(OpKind::Or).eval(&[bits(w, 0x0f)]);
    assert_eq!((num(&or.bits), num(&or.care)), (0x0f, 0x0f));
    assert_dont_care(&with_dc(OpKind::Xor).eval(&[bits(w, 0x0f)]), "xor");
    assert_dont_care(&with_dc(OpKind::Add).eval(&[bits(w, 1)]), "add");
    assert_dont_care(&with_dc(OpKind::DivU).eval(&[bits(w, 1)]), "divu");
    assert_dont_care(&with_dc(OpKind::Shl).eval(&[bits(w, 1)]), "shl by dontcare");
    // A don't-care bit 3 reaches bits 3 and up of a sum.
    let part = One::new(&[w], |ir, md, ins| {
        let d = ir
            .add_op(md, OpSpec::DontCare { width: 1 }, None, None)
            .unwrap();
        let lo = ir
            .add_op(
                md,
                OpSpec::Slice {
                    a: ins[0],
                    low: 0,
                    width: 3,
                },
                None,
                None,
            )
            .unwrap();
        let hi = ir
            .add_op(
                md,
                OpSpec::Slice {
                    a: ins[0],
                    low: 4,
                    width: 4,
                },
                None,
                None,
            )
            .unwrap();
        let args = [value(ir, hi), value(ir, d), value(ir, lo)];
        let cat = ir
            .add_op(
                md,
                OpSpec::Nary {
                    kind: OpKind::Concat,
                    args: &args,
                },
                None,
                None,
            )
            .unwrap();
        let sum_args = [value(ir, cat), ins[0]];
        let op = ir
            .add_op(
                md,
                OpSpec::Nary {
                    kind: OpKind::Add,
                    args: &sum_args,
                },
                None,
                None,
            )
            .unwrap();
        value(ir, op)
    });
    let got = part.eval(&[bits(w, 0x03)]);
    assert_eq!((num(&got.bits), num(&got.care)), (0x06, 0x07));
    // A shift moves care bits and shifts in known zeros.
    let shifted = One::new(&[w], |ir, md, ins| {
        let d = ir
            .add_op(md, OpSpec::DontCare { width: 4 }, None, None)
            .unwrap();
        let lo = ir
            .add_op(
                md,
                OpSpec::Slice {
                    a: ins[0],
                    low: 0,
                    width: 4,
                },
                None,
                None,
            )
            .unwrap();
        let args = [value(ir, d), value(ir, lo)];
        let cat = ir
            .add_op(
                md,
                OpSpec::Nary {
                    kind: OpKind::Concat,
                    args: &args,
                },
                None,
                None,
            )
            .unwrap();
        let by = ir
            .add_op(md, OpSpec::Const(&bits(w, 2)), None, None)
            .unwrap();
        let sh = [value(ir, cat), value(ir, by)];
        let op = ir
            .add_op(
                md,
                OpSpec::Nary {
                    kind: OpKind::ShrU,
                    args: &sh,
                },
                None,
                None,
            )
            .unwrap();
        value(ir, op)
    });
    let got = shifted.eval(&[bits(w, 0x0e)]);
    assert_eq!((num(&got.bits), num(&got.care)), (0x03, 0xc3));
    // A don't-care select keeps the bits on which both data agree.
    let mux = One::new(&[w, w], |ir, md, ins| {
        let d = ir
            .add_op(md, OpSpec::DontCare { width: 1 }, None, None)
            .unwrap();
        let op = ir
            .add_op(
                md,
                OpSpec::Mux {
                    sel: value(ir, d),
                    t: ins[0],
                    f: ins[1],
                },
                None,
                None,
            )
            .unwrap();
        value(ir, op)
    });
    let got = mux.eval(&[bits(w, 0b1100), bits(w, 0b1010)]);
    assert_eq!((num(&got.bits), num(&got.care)), (0b1000, 0xf9));
    // A tri-state driver that is off is a don't-care.
    let tri = One::op(&[1, w], |ins| OpSpec::Tristate {
        en: ins[0],
        data: ins[1],
    });
    assert_dont_care(&tri.eval(&[bits(1, 0), bits(w, 5)]), "tristate off");
    assert_known(
        &tri.eval(&[bits(1, 1), bits(w, 5)]),
        &bits(w, 5),
        "tristate on",
    );
    // `eq` is decided by one known bit that differs.
    let eq = One::new(&[w, w], |ir, md, ins| {
        let d = ir
            .add_op(md, OpSpec::DontCare { width: 4 }, None, None)
            .unwrap();
        let lo = ir
            .add_op(
                md,
                OpSpec::Slice {
                    a: ins[0],
                    low: 0,
                    width: 4,
                },
                None,
                None,
            )
            .unwrap();
        let args = [value(ir, d), value(ir, lo)];
        let cat = ir
            .add_op(
                md,
                OpSpec::Nary {
                    kind: OpKind::Concat,
                    args: &args,
                },
                None,
                None,
            )
            .unwrap();
        let op = ir
            .add_op(
                md,
                OpSpec::Icmp {
                    pred: Pred::Eq,
                    a: value(ir, cat),
                    b: ins[1],
                },
                None,
                None,
            )
            .unwrap();
        value(ir, op)
    });
    assert_known(
        &eq.eval(&[bits(w, 0x0f), bits(w, 0x00)]),
        &bits(1, 0),
        "eq differs",
    );
    assert_dont_care(
        &eq.eval(&[bits(w, 0x0f), bits(w, 0xff)]),
        "eq on the known bits only",
    );
}

/// A callee `sub(a) = not a` and a top module `top(x) = inst sub(x) + x`.
fn hierarchy() -> (WordIr, WModuleId, ValueId, OpId, ValueId) {
    let mut ir = WordIr::new();
    let sub = ir.add_module("sub").unwrap();
    let a = ir
        .add_op(
            sub,
            OpSpec::Input {
                name: "a",
                width: 8,
            },
            None,
            None,
        )
        .unwrap();
    let na = ir
        .add_op(
            sub,
            OpSpec::Nary {
                kind: OpKind::Not,
                args: &[value(&ir, a)],
            },
            None,
            None,
        )
        .unwrap();
    ir.add_op(
        sub,
        OpSpec::Output {
            name: "y",
            value: value(&ir, na),
        },
        None,
        None,
    )
    .unwrap();
    let top = ir.add_module("top").unwrap();
    let x = ir
        .add_op(
            top,
            OpSpec::Input {
                name: "x",
                width: 8,
            },
            None,
            None,
        )
        .unwrap();
    let xv = value(&ir, x);
    let inst = ir
        .add_op(
            top,
            OpSpec::Inst {
                callee: sub,
                name: "u0",
                args: &[xv],
            },
            None,
            None,
        )
        .unwrap();
    let sum = ir
        .add_op(
            top,
            OpSpec::Nary {
                kind: OpKind::Add,
                args: &[value(&ir, inst), xv],
            },
            None,
            None,
        )
        .unwrap();
    let out = value(&ir, sum);
    ir.add_op(
        top,
        OpSpec::Output {
            name: "q",
            value: out,
        },
        None,
        None,
    )
    .unwrap();
    (ir, top, xv, inst, out)
}

#[test]
fn instance_output_is_free() {
    let (ir, top, x, inst, out) = hierarchy();
    let iv = value(&ir, inst);
    // The given instance output is used as is; the callee is not evaluated (`not 3` would
    // give 0xfc).
    let vals = eval_comb(&ir, top, &[(x, bits(8, 3)), (iv, bits(8, 0x10))]).unwrap();
    let q = &vals.iter().find(|(v, _)| *v == out).unwrap().1;
    assert_known(q, &bits(8, 0x13), "q");
    // Values come back ascending, the free ones among them.
    let ids: Vec<ValueId> = vals.iter().map(|(v, _)| *v).collect();
    assert_eq!(ids, vec![x, iv, out]);
    // Without the instance output the add cannot be evaluated.
    let d = eval_comb(&ir, top, &[(x, bits(8, 3))]).unwrap_err();
    assert_eq!(d.code().as_str(), "WRD0301");
    assert_eq!(
        d.message,
        format!(
            "{} (word.add) of top reads {iv}, the result of {inst} (word.inst), which is not a free value",
            ir.value_op(out)
        )
    );
}

#[test]
fn free_values_must_fit_the_module() {
    let (ir, top, x, inst, out) = hierarchy();
    let iv = value(&ir, inst);
    let mut cases = vec![
        (
            vec![(out, bits(8, 0))],
            format!("free value {out} is not an input, state or instance output of top"),
        ),
        (
            vec![(x, bits(7, 0)), (iv, bits(8, 0))],
            format!("free value {x} has 7 bits, and the value has 8"),
        ),
        (
            vec![(x, bits(8, 0)), (x, bits(8, 1))],
            format!("free value {x} is given twice"),
        ),
        (
            vec![(ValueId::new(999), bits(8, 0))],
            "free value wval#999 does not exist".to_owned(),
        ),
    ];
    // The input of `sub` is not a value of `top`.
    let sub_in = ValueId::new(0);
    cases.push((
        vec![(sub_in, bits(8, 0))],
        format!("free value {sub_in} is not an input, state or instance output of top"),
    ));
    for (free, msg) in cases {
        let d = eval_comb(&ir, top, &free).unwrap_err();
        assert_eq!(d.code().as_str(), "WRD0302", "{msg}");
        assert_eq!(d.message, msg);
    }
}

#[test]
fn combinational_cycle_is_wrd0104() {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let a = ir
        .add_op(
            m,
            OpSpec::Input {
                name: "a",
                width: 4,
            },
            None,
            None,
        )
        .unwrap();
    let av = value(&ir, a);
    let x = ir
        .add_op(
            m,
            OpSpec::Nary {
                kind: OpKind::Not,
                args: &[av],
            },
            None,
            None,
        )
        .unwrap();
    let y = ir
        .add_op(
            m,
            OpSpec::Nary {
                kind: OpKind::And,
                args: &[value(&ir, x), av],
            },
            None,
            None,
        )
        .unwrap();
    let z = ir
        .add_op(
            m,
            OpSpec::Nary {
                kind: OpKind::Not,
                args: &[value(&ir, y)],
            },
            None,
            None,
        )
        .unwrap();
    ir.add_op(
        m,
        OpSpec::Output {
            name: "q",
            value: value(&ir, z),
        },
        None,
        None,
    )
    .unwrap();
    ir.set_arg(x, 0, value(&ir, y)).unwrap();
    let d = eval_comb(&ir, m, &[(av, bits(4, 1))]).unwrap_err();
    assert_eq!(d.code().as_str(), "WRD0104");
    assert_eq!(
        d.message,
        format!("combinational cycle in top through {x}, {y}")
    );
}

/// A module with a register `q` of 8 bits: `reg clk, d [en e] [rst kind r, v]`, and a latch.
struct State {
    ir: WordIr,
    m: WModuleId,
    ins: Vec<ValueId>,
    reg: OpId,
    latch: OpId,
}

fn state(en: bool, reset: Option<ResetKind>) -> State {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let mut ins = Vec::new();
    for (name, w) in [("clk", 1), ("d", 8), ("e", 1), ("r", 1)] {
        let op = ir
            .add_op(m, OpSpec::Input { name, width: w }, None, None)
            .unwrap();
        ins.push(value(&ir, op));
    }
    let v = ir
        .add_op(m, OpSpec::Const(&bits(8, 0x5a)), None, None)
        .unwrap();
    let reg = ir
        .add_op(
            m,
            OpSpec::Reg {
                name: "r1",
                clk: ins[0],
                d: ins[1],
                en: en.then_some(ins[2]),
                reset: reset.map(|kind| Reset {
                    kind,
                    signal: ins[3],
                    value: value(&ir, v),
                }),
            },
            None,
            None,
        )
        .unwrap();
    let latch = ir
        .add_op(
            m,
            OpSpec::Latch {
                name: "l1",
                en: ins[2],
                d: ins[1],
            },
            None,
            None,
        )
        .unwrap();
    ir.add_op(
        m,
        OpSpec::Output {
            name: "q",
            value: value(&ir, reg),
        },
        None,
        None,
    )
    .unwrap();
    ir.add_op(
        m,
        OpSpec::Output {
            name: "l",
            value: value(&ir, latch),
        },
        None,
        None,
    )
    .unwrap();
    State {
        ir,
        m,
        ins,
        reg,
        latch,
    }
}

impl State {
    fn vals(&self, d: u128, e: u128, r: u128, held: u128) -> Vec<(ValueId, Val)> {
        let mut free: Vec<(ValueId, Bits)> = vec![
            (self.ins[0], bits(1, 0)),
            (self.ins[1], bits(8, d)),
            (self.ins[2], bits(1, e)),
            (self.ins[3], bits(1, r)),
        ];
        free.push((value(&self.ir, self.reg), bits(8, held)));
        free.push((value(&self.ir, self.latch), bits(8, held)));
        eval_comb(&self.ir, self.m, &free).unwrap()
    }
}

#[test]
fn register_and_latch_outputs_are_free() {
    let s = state(true, None);
    let free = [
        (s.ins[0], bits(1, 0)),
        (s.ins[1], bits(8, 1)),
        (s.ins[2], bits(1, 1)),
    ];
    let d = eval_comb(&s.ir, s.m, &free).unwrap_err();
    assert_eq!(d.code().as_str(), "WRD0301");
    assert!(
        d.message.contains("(word.output) of top reads"),
        "{}",
        d.message
    );
    assert!(d.message.contains("(word.reg)"), "{}", d.message);
    let vals = s.vals(1, 1, 0, 0x33);
    let q = &vals
        .iter()
        .find(|(v, _)| *v == value(&s.ir, s.reg))
        .unwrap()
        .1;
    assert_known(q, &bits(8, 0x33), "the register shows the given value");
}

#[test]
fn reg_next_follows_enable_and_reset() {
    // No enable, no reset: takes d.
    let s = state(false, None);
    assert_known(
        &reg_next(&s.ir, s.reg, &s.vals(7, 0, 0, 1)).unwrap(),
        &bits(8, 7),
        "plain",
    );
    // Enable 0 keeps the value, 1 takes d.
    let s = state(true, None);
    assert_known(
        &reg_next(&s.ir, s.reg, &s.vals(7, 0, 0, 1)).unwrap(),
        &bits(8, 1),
        "en 0",
    );
    assert_known(
        &reg_next(&s.ir, s.reg, &s.vals(7, 1, 0, 1)).unwrap(),
        &bits(8, 7),
        "en 1",
    );
    // Reset has priority over enable, sync and async alike.
    for kind in [ResetKind::Sync, ResetKind::Async] {
        let s = state(true, Some(kind));
        assert_known(
            &reg_next(&s.ir, s.reg, &s.vals(7, 0, 1, 1)).unwrap(),
            &bits(8, 0x5a),
            "rst, en 0",
        );
        assert_known(
            &reg_next(&s.ir, s.reg, &s.vals(7, 1, 1, 1)).unwrap(),
            &bits(8, 0x5a),
            "rst, en 1",
        );
        assert_known(
            &reg_next(&s.ir, s.reg, &s.vals(7, 1, 0, 1)).unwrap(),
            &bits(8, 7),
            "no rst",
        );
    }
    // A reset under the enable acts only while the enable is 1.
    let s = state(true, Some(ResetKind::SyncEn));
    assert_known(
        &reg_next(&s.ir, s.reg, &s.vals(7, 0, 1, 1)).unwrap(),
        &bits(8, 1),
        "rst under the enable, en 0",
    );
    assert_known(
        &reg_next(&s.ir, s.reg, &s.vals(7, 1, 1, 1)).unwrap(),
        &bits(8, 0x5a),
        "rst under the enable, en 1",
    );
    assert_known(
        &reg_next(&s.ir, s.reg, &s.vals(7, 1, 0, 1)).unwrap(),
        &bits(8, 7),
        "no rst under the enable, en 1",
    );
    // A don't-care enable keeps the bits on which d and the value agree.
    let s = state(true, None);
    let mut vals = s.vals(0b1100, 0, 0, 0b1010);
    let e = vals.iter_mut().find(|(v, _)| *v == s.ins[2]).unwrap();
    e.1 = Val::dont_care(1);
    let got = reg_next(&s.ir, s.reg, &vals).unwrap();
    assert_eq!((num(&got.bits), num(&got.care)), (0b1000, 0xf9));
}

#[test]
fn latch_next_is_transparent_while_enabled() {
    let s = state(true, None);
    assert_known(
        &latch_next(&s.ir, s.latch, &s.vals(7, 1, 0, 1)).unwrap(),
        &bits(8, 7),
        "open",
    );
    assert_known(
        &latch_next(&s.ir, s.latch, &s.vals(7, 0, 0, 1)).unwrap(),
        &bits(8, 1),
        "closed",
    );
}

#[test]
fn free_order_does_not_change_the_result() {
    let (ir, top, x, inst, _) = hierarchy();
    let iv = value(&ir, inst);
    let a = eval_comb(&ir, top, &[(iv, bits(8, 9)), (x, bits(8, 3))]).unwrap();
    let b = eval_comb(&ir, top, &[(x, bits(8, 3)), (iv, bits(8, 9))]).unwrap();
    assert_eq!(a, b);
    // A prepared evaluator gives the same values on every pattern.
    let ev = Evaluator::new(&ir, top).unwrap();
    for (xv, i) in [(3, 9), (0, 0), (0xff, 1)] {
        let free = [(x, bits(8, xv)), (iv, bits(8, i))];
        assert_eq!(ev.eval(&free).unwrap(), eval_comb(&ir, top, &free).unwrap());
    }
}

#[test]
fn refines_needs_every_reference_care_bit() {
    let known = |w, v| Val::known(bits(w, v));
    let part = |w, v: u128, care: u128| Val {
        bits: bits(w, v & care),
        care: bits(w, care),
    };
    assert!(refines(&known(8, 5), &known(8, 5)));
    assert!(!refines(&known(8, 5), &known(8, 4)));
    // The implementation may fix a bit that the reference leaves open.
    assert!(refines(&Val::dont_care(8), &known(8, 0x33)));
    assert!(refines(&part(8, 0b01, 0b11), &known(8, 0b1101)));
    // It may not leave open a bit that the reference fixes.
    assert!(!refines(&known(8, 5), &Val::dont_care(8)));
    assert!(!refines(&part(8, 0b01, 0b11), &part(8, 0b01, 0b01)));
    // Nor change one.
    assert!(!refines(&part(8, 0b01, 0b11), &known(8, 0b11)));
    // Widths must match.
    assert!(!refines(&known(8, 5), &known(9, 5)));
    // Wide values.
    let wide = bits_hi(130, u128::MAX, 3);
    assert!(refines(
        &Val::known(wide.clone()),
        &Val::known(wide.clone())
    ));
    assert!(!refines(
        &Val::known(wide),
        &Val::known(bits_hi(130, u128::MAX, 1))
    ));
}

#[test]
fn implementation_that_drops_care_does_not_refine() {
    // The reference is `not a`; implementations that turn it into a `dontcare` or into a
    // `tristate` that is off leave a fixed bit open.
    let reference = unary(OpKind::Not, 8).eval(&[bits(8, 0xa5)]);
    let dc = One::new(&[8], |ir, md, _| {
        let op = ir
            .add_op(md, OpSpec::DontCare { width: 8 }, None, None)
            .unwrap();
        value(ir, op)
    });
    assert!(!refines(&reference, &dc.eval(&[bits(8, 0xa5)])));
    let tri = One::new(&[1, 8], |ir, md, ins| {
        let n = ir
            .add_op(
                md,
                OpSpec::Nary {
                    kind: OpKind::Not,
                    args: &ins[1..],
                },
                None,
                None,
            )
            .unwrap();
        let op = ir
            .add_op(
                md,
                OpSpec::Tristate {
                    en: ins[0],
                    data: value(ir, n),
                },
                None,
                None,
            )
            .unwrap();
        value(ir, op)
    });
    assert!(!refines(
        &reference,
        &tri.eval(&[bits(1, 0), bits(8, 0xa5)])
    ));
    assert!(refines(&reference, &tri.eval(&[bits(1, 1), bits(8, 0xa5)])));
}

#[test]
fn next_state_helpers_check_their_op_and_values() {
    let s = state(true, Some(ResetKind::Sync));
    let vals = s.vals(7, 1, 0, 1);
    let d = reg_next(&s.ir, s.latch, &vals).unwrap_err();
    assert_eq!(d.code().as_str(), "WRD0303");
    assert_eq!(
        d.message,
        format!("reg_next needs a word.reg, and {} is a word.latch", s.latch)
    );
    let d = latch_next(&s.ir, s.reg, &vals).unwrap_err();
    assert_eq!(d.code().as_str(), "WRD0303");
    assert_eq!(
        d.message,
        format!("latch_next needs a word.latch, and {} is a word.reg", s.reg)
    );
    // A value that `vals` does not hold.
    let without: Vec<(ValueId, Val)> = vals
        .iter()
        .filter(|(v, _)| *v != s.ins[2])
        .cloned()
        .collect();
    let d = reg_next(&s.ir, s.reg, &without).unwrap_err();
    assert_eq!(d.code().as_str(), "WRD0301");
    assert_eq!(
        d.message,
        format!(
            "reg_next of {} (word.reg) reads {}, which the values do not give",
            s.reg, s.ins[2]
        )
    );
    let d = latch_next(&s.ir, s.latch, &without).unwrap_err();
    assert_eq!(d.code().as_str(), "WRD0301");
}

/// The values of the gate module with every input and the gate output 0.
fn vals_of(ir: &WordIr, m: WModuleId, ins: &[ValueId], gv: ValueId) -> Vec<(ValueId, Val)> {
    let mut free: Vec<(ValueId, Bits)> = ins.iter().map(|v| (*v, bits(1, 0))).collect();
    free.push((gv, bits(1, 0)));
    eval_comb(ir, m, &free).unwrap()
}

/// A module with a clock gate `g = clock_gate(clk, en, te)` and an output of it.
fn gate() -> (WordIr, WModuleId, Vec<ValueId>, OpId) {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let mut ins = Vec::new();
    for name in ["clk", "en", "te"] {
        let op = ir
            .add_op(m, OpSpec::Input { name, width: 1 }, None, None)
            .unwrap();
        ins.push(value(&ir, op));
    }
    let g = ir
        .add_op(
            m,
            OpSpec::ClockGate {
                name: "c1",
                clk: ins[0],
                en: ins[1],
                te: ins[2],
            },
            None,
            None,
        )
        .unwrap();
    ir.add_op(
        m,
        OpSpec::Output {
            name: "gclk",
            value: value(&ir, g),
        },
        None,
        None,
    )
    .unwrap();
    (ir, m, ins, g)
}

#[test]
fn clock_gate_output_is_free() {
    let (ir, m, ins, g) = gate();
    let gv = value(&ir, g);
    let mut free: Vec<(ValueId, Bits)> = ins.iter().map(|v| (*v, bits(1, 1))).collect();
    let d = eval_comb(&ir, m, &free).unwrap_err();
    assert_eq!(d.code().as_str(), "WRD0301");
    assert!(d.message.contains("(word.clock_gate)"), "{}", d.message);
    // The given value is used as is, whatever the operands are.
    free.push((gv, bits(1, 0)));
    let vals = eval_comb(&ir, m, &free).unwrap();
    assert_known(
        &vals.iter().find(|(v, _)| *v == gv).unwrap().1,
        &bits(1, 0),
        "gclk",
    );
}

#[test]
fn clock_gate_next_latches_the_enable_while_the_clock_is_low() {
    let (ir, m, ins, g) = gate();
    let gv = value(&ir, g);
    let run = |clk, en, te, latched| {
        let free = [
            (ins[0], bits(1, clk)),
            (ins[1], bits(1, en)),
            (ins[2], bits(1, te)),
            (gv, bits(1, 0)),
        ];
        let vals = eval_comb(&ir, m, &free).unwrap();
        let next = clock_gate_next(&ir, g, &vals, &Val::known(bits(1, latched))).unwrap();
        (num(&next.latched.bits), num(&next.out.bits))
    };
    // While the clock is 0 the latch follows `en | te` and the output is 0.
    assert_eq!(run(0, 1, 0, 0), (1, 0));
    assert_eq!(run(0, 0, 1, 0), (1, 0));
    assert_eq!(run(0, 0, 0, 1), (0, 0));
    // While the clock is 1 the latch holds and the output is the held enable.
    assert_eq!(run(1, 0, 0, 1), (1, 1));
    assert_eq!(run(1, 1, 1, 0), (0, 0));
    let input = ir.value_op(ins[0]);
    let d =
        clock_gate_next(&ir, input, &vals_of(&ir, m, &ins, gv), &Val::dont_care(1)).unwrap_err();
    assert_eq!(d.code().as_str(), "WRD0303");
    assert_eq!(
        d.message,
        format!("clock_gate_next needs a word.clock_gate, and {input} is a word.input")
    );
}

#[test]
fn clock_gate_clock_path_is_combinational() {
    // `clk = not gclk` is a loop through the clock path, which the verifier keeps; a loop
    // through the enable is cut by the latch.
    let build = |through_clock: bool| {
        let (mut ir, m, ins, g) = gate();
        let n = ir
            .add_op(
                m,
                OpSpec::Nary {
                    kind: OpKind::Not,
                    args: &[value(&ir, g)],
                },
                None,
                None,
            )
            .unwrap();
        ir.set_arg(g, u32::from(!through_clock), value(&ir, n))
            .unwrap();
        (ir, m, ins, g, n)
    };
    let (ir, m, _, g, n) = build(true);
    let d = eval_comb(&ir, m, &[]).unwrap_err();
    assert_eq!(d.code().as_str(), "WRD0104");
    assert_eq!(
        d.message,
        format!("combinational cycle in top through {g}, {n}")
    );
    let (ir, m, ins, g, _) = build(false);
    let free = [
        (ins[0], bits(1, 1)),
        (ins[2], bits(1, 0)),
        (value(&ir, g), bits(1, 1)),
    ];
    assert!(eval_comb(&ir, m, &free).is_ok());
}

/// `x` of `w` bits as `Bits`.
fn big_bits(w: u32, x: &BigUint) -> Bits {
    Bits::from_words(w, &x.to_u32_digits()).unwrap()
}

/// The value of `x` of `w` bits, two's complement.
fn signed_big(x: &BigUint, w: u32) -> BigInt {
    let v = BigInt::from(x.clone());
    if x.bit(u64::from(w - 1)) {
        v - (BigInt::from(1) << w)
    } else {
        v
    }
}

/// `x` modulo `2^w`, as the least non-negative residue.
fn residue(x: &BigInt, w: u32) -> BigUint {
    let m = BigInt::from(1) << w;
    let mut r = x % &m;
    if r.sign() == num_bigint::Sign::Minus {
        r += &m;
    }
    r.to_biguint().unwrap()
}

/// The result of `kind` on `a` and `b` of `w` bits, from the definitions on `BigInt`.
fn reference_big(kind: OpKind, a: &BigUint, b: &BigUint, w: u32) -> Option<BigUint> {
    let (ia, ib) = (BigInt::from(a.clone()), BigInt::from(b.clone()));
    let (sa, sb) = (signed_big(a, w), signed_big(b, w));
    let zero = BigUint::from(0u8);
    let wb = BigUint::from(w);
    Some(match kind {
        OpKind::Add => residue(&(ia + ib), w),
        OpKind::Sub => residue(&(ia - ib), w),
        OpKind::Mul => residue(&(ia * ib), w),
        OpKind::DivU if *b != zero => a / b,
        OpKind::ModU if *b != zero => a % b,
        OpKind::DivS if *b != zero => residue(&(sa / sb), w),
        OpKind::ModS if *b != zero => residue(&(sa % sb), w),
        OpKind::And => a & b,
        OpKind::Or => a | b,
        OpKind::Xor => a ^ b,
        OpKind::Shl if *b >= wb => zero,
        OpKind::Shl => residue(&(ia << u32::try_from(b).unwrap()), w),
        OpKind::ShrU if *b >= wb => zero,
        OpKind::ShrU => a >> u32::try_from(b).unwrap(),
        OpKind::ShrS => {
            let by = u32::try_from(b).unwrap_or(w).min(w - 1);
            // `>>` on a negative `BigInt` rounds toward minus infinity: the sign fill.
            residue(&(sa >> by), w)
        }
        _ => return None,
    })
}

fn samples_130() -> Vec<BigUint> {
    let w = 130;
    let one = BigUint::from(1u8);
    let max = (&one << w) - 1u8;
    let pattern = (0..w)
        .step_by(2)
        .fold(BigUint::from(0u8), |s, i| s | (&one << i));
    vec![
        BigUint::from(0u8),
        one.clone(),
        BigUint::from(2u8),
        BigUint::from(3u8),
        BigUint::from(129u8),
        BigUint::from(130u8),
        &one << 64,
        (&one << 65) + 7u8,
        &one << (w - 1),
        (&one << (w - 1)) - 1u8,
        pattern,
        max,
    ]
}

#[test]
fn binary_ops_match_big_reference_at_130_bits() {
    use OpKind::*;
    let w = 130;
    for kind in [
        Add, Sub, Mul, DivU, DivS, ModU, ModS, And, Or, Xor, Shl, ShrU, ShrS,
    ] {
        let one = binary(kind, w);
        for a in samples_130() {
            for b in samples_130() {
                let got = one.eval(&[big_bits(w, &a), big_bits(w, &b)]);
                let what = format!("{} {a:#x} {b:#x} at {w}", kind.name());
                match reference_big(kind, &a, &b, w) {
                    Some(r) => assert_known(&got, &big_bits(w, &r), &what),
                    None => assert_dont_care(&got, &what),
                }
            }
        }
    }
}

#[test]
fn unary_ops_and_compares_match_big_reference_at_130_bits() {
    let w = 130;
    let max = (BigUint::from(1u8) << w) - 1u8;
    let preds = [
        Pred::Eq,
        Pred::Ne,
        Pred::Ult,
        Pred::Ule,
        Pred::Ugt,
        Pred::Uge,
        Pred::Slt,
        Pred::Sle,
        Pred::Sgt,
        Pred::Sge,
    ];
    for a in samples_130() {
        let ia = BigInt::from(a.clone());
        let cases = [
            (OpKind::Neg, residue(&-ia, w), w),
            (OpKind::Not, &a ^ &max, w),
            (OpKind::AndR, BigUint::from(u8::from(a == max)), 1),
            (
                OpKind::OrR,
                BigUint::from(u8::from(a != BigUint::from(0u8))),
                1,
            ),
            (OpKind::XorR, BigUint::from(a.count_ones() % 2), 1),
        ];
        for (kind, want, rw) in cases {
            let got = unary(kind, w).eval(&[big_bits(w, &a)]);
            assert_known(
                &got,
                &big_bits(rw, &want),
                &format!("{} {a:#x}", kind.name()),
            );
        }
        for b in samples_130() {
            let (sa, sb) = (signed_big(&a, w), signed_big(&b, w));
            for pred in preds {
                let want = match pred {
                    Pred::Eq => a == b,
                    Pred::Ne => a != b,
                    Pred::Ult => a < b,
                    Pred::Ule => a <= b,
                    Pred::Ugt => a > b,
                    Pred::Uge => a >= b,
                    Pred::Slt => sa < sb,
                    Pred::Sle => sa <= sb,
                    Pred::Sgt => sa > sb,
                    Pred::Sge => sa >= sb,
                };
                let one = One::op(&[w, w], |ins| OpSpec::Icmp {
                    pred,
                    a: ins[0],
                    b: ins[1],
                });
                let got = one.eval(&[big_bits(w, &a), big_bits(w, &b)]);
                assert_known(
                    &got,
                    &bits(1, u128::from(want)),
                    &format!("{pred:?} {a:#x} {b:#x}"),
                );
            }
        }
    }
}

#[test]
fn reg_next_reads_only_what_the_formula_needs() {
    let only = |s: &State, keep: &[ValueId]| -> Vec<(ValueId, Val)> {
        s.vals(7, 1, 0, 1)
            .into_iter()
            .filter(|(v, _)| keep.contains(v))
            .collect()
    };
    // Without an enable or a reset: `d` alone, no clock and no present value.
    let s = state(false, None);
    let got = reg_next(&s.ir, s.reg, &only(&s, &[s.ins[1]])).unwrap();
    assert_known(&got, &bits(8, 7), "d alone");
    // With an enable: the enable and the present value too.
    let s = state(true, None);
    let present = value(&s.ir, s.reg);
    let got = reg_next(&s.ir, s.reg, &only(&s, &[s.ins[1], s.ins[2], present])).unwrap();
    assert_known(&got, &bits(8, 7), "enable");
    let d = reg_next(&s.ir, s.reg, &only(&s, &[s.ins[1], s.ins[2]])).unwrap_err();
    assert_eq!(d.code().as_str(), "WRD0301");
    assert!(
        d.message.contains(&format!("reads {present}")),
        "{}",
        d.message
    );
    // With a reset and no enable: the reset and its value, no present value.
    let s = state(false, Some(ResetKind::Async));
    let rv = s.ir.op_args(s.reg)[3];
    let got = reg_next(&s.ir, s.reg, &only(&s, &[s.ins[1], s.ins[3], rv])).unwrap();
    assert_known(&got, &bits(8, 7), "reset 0");
}

#[test]
fn unverified_ops_are_wrd0103_and_wrd0109() {
    // The builder refuses both shapes, so the test makes them with the unchecked builder.
    let mut ir = WordIr::new();
    let other = ir.add_module("other").unwrap();
    let x = ir
        .add_op(
            other,
            OpSpec::Input {
                name: "x",
                width: 4,
            },
            None,
            None,
        )
        .unwrap();
    let xv = value(&ir, x);
    let m = ir.add_module("top").unwrap();
    let foreign = ir.add_op_unchecked(
        m,
        OpKind::Not,
        &[xv],
        [0, 0],
        &[crate::ty::Ty::Int(4)],
        None,
        None,
    );
    let d = Evaluator::new(&ir, m).unwrap_err();
    assert_eq!(d.code().as_str(), "WRD0103");
    assert_eq!(
        d.message,
        format!("{foreign} reads {xv}, which is not a value of top")
    );
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let a = ir
        .add_op(
            m,
            OpSpec::Input {
                name: "a",
                width: 4,
            },
            None,
            None,
        )
        .unwrap();
    let av = value(&ir, a);
    let bad = ir.add_op_unchecked(
        m,
        OpKind::Icmp,
        &[av, av],
        [10, 0],
        &[crate::ty::Ty::Int(1)],
        None,
        None,
    );
    let d = Evaluator::new(&ir, m).unwrap_err();
    assert_eq!(d.code().as_str(), "WRD0109");
    assert_eq!(
        d.message,
        format!("{bad} has the unknown icmp predicate 10")
    );
}
