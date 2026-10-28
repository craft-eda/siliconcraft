//! A property test of the care rule: every bit that the evaluator cares about has the same
//! value under every completion of the don't-care bits of the operands.
//!
//! Each case builds one op on operands of at most 6 bits whose don't-care bits come from
//! `dontcare` pieces, evaluates it, and compares each cared result bit with the `u128`
//! reference under all completions. A completion under which the reference is undefined (a
//! zero divisor, a select that is not one-hot, a `tristate` that is off) allows any value, so
//! then no bit may be cared about.

#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss,
    clippy::match_same_arms,
    clippy::unwrap_used,
    clippy::too_many_lines,
    clippy::many_single_char_names,
    reason = "test arithmetic on u128 with short names for operands"
)]

use proptest::prelude::*;
use proptest::test_runner::{Config, RngSeed, TestRunner};

use crate::{
    Bits, OpKind, OpSpec, Pred, Reset, ResetKind, Val, ValueId, WModuleId, WordIr, clock_gate_next,
    eval_comb, latch_next, reg_next,
};

/// The most don't-care bits of one case, so that a case has at most 2^12 completions.
const MAX_DC: u32 = 12;

fn mask(w: u32) -> u128 {
    (1u128 << w) - 1
}

fn sx(v: u128, w: u32) -> i128 {
    if v >> (w - 1) & 1 == 1 {
        (v as i128) - (1i128 << w)
    } else {
        v as i128
    }
}

fn bits(w: u32, v: u128) -> Bits {
    Bits::from_u64(w, (v & mask(w)) as u64).unwrap()
}

fn num(b: &Bits) -> u128 {
    b.words()
        .iter()
        .enumerate()
        .fold(0, |v, (i, w)| v | u128::from(*w) << (32 * i))
}

/// A splitmix64 stream over the seeds of a case.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
}

/// The op of a case.
#[derive(Clone, Copy, Debug)]
enum P {
    Bin(OpKind),
    Un(OpKind),
    Icmp(Pred),
    Slice(u32, u32),
    Concat,
    Replicate(u32),
    Ext(OpKind, u32),
    Mux,
    Onehot,
    Tristate,
}

const KINDS: usize = 30;

fn op_of(i: usize, w: u32, r: &mut Rng) -> P {
    use OpKind::*;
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
    let bins = [
        Add, Sub, Mul, DivU, DivS, ModU, ModS, And, Or, Xor, Shl, ShrU, ShrS,
    ];
    let uns = [Neg, Not, AndR, OrR, XorR];
    match i {
        0..13 => P::Bin(bins[i]),
        13..18 => P::Un(uns[i - 13]),
        18 => P::Icmp(preds[r.below(10) as usize]),
        19 => {
            let low = r.below(u64::from(w)) as u32;
            P::Slice(low, 1 + r.below(u64::from(w - low)) as u32)
        }
        20 => P::Concat,
        21 => P::Replicate(1 + r.below(3) as u32),
        22 | 23 => P::Ext(if i == 22 { Zext } else { Sext }, w + 1 + r.below(3) as u32),
        24 => P::Mux,
        25 => P::Onehot,
        26 => P::Tristate,
        // Extra weight on the arithmetic that carries.
        27 => P::Bin(Sub),
        28 => P::Un(Neg),
        _ => P::Bin(Mul),
    }
}

/// The operand widths of `p` at width `w`, and the second width of a `concat`.
fn widths(p: P, w: u32, r: &mut Rng) -> Vec<u32> {
    match p {
        P::Bin(_) | P::Icmp(_) => vec![w, w],
        P::Un(_) | P::Slice(..) | P::Replicate(_) | P::Ext(..) => vec![w],
        P::Concat => vec![w, 1 + r.below(6) as u32],
        P::Mux => vec![1, w, w],
        P::Onehot => {
            let n = 2 + r.below(2) as u32;
            let mut v = vec![n];
            v.extend(std::iter::repeat_n(w, n as usize));
            v
        }
        P::Tristate => vec![1, w],
    }
}

/// The reference value of `p` on `x`, or `None` where it is undefined.
fn reference(p: P, x: &[u128], ws: &[u32]) -> Option<u128> {
    let w = ws[0];
    let m = mask(w);
    Some(match p {
        P::Bin(k) => {
            let (a, b) = (x[0], x[1]);
            let (sa, sb) = (sx(a, w), sx(b, w));
            match k {
                OpKind::Add => (a + b) & m,
                OpKind::Sub => a.wrapping_sub(b) & m,
                OpKind::Mul => (a * b) & m,
                OpKind::DivU | OpKind::ModU | OpKind::DivS | OpKind::ModS if b == 0 => {
                    return None;
                }
                OpKind::DivU => a / b,
                OpKind::ModU => a % b,
                OpKind::DivS => (sa / sb) as u128 & m,
                OpKind::ModS => (sa % sb) as u128 & m,
                OpKind::And => a & b,
                OpKind::Or => a | b,
                OpKind::Xor => a ^ b,
                OpKind::Shl if b >= u128::from(w) => 0,
                OpKind::Shl => (a << b) & m,
                OpKind::ShrU if b >= u128::from(w) => 0,
                OpKind::ShrU => a >> b,
                _ => (sa >> b.min(u128::from(w - 1))) as u128 & m,
            }
        }
        P::Un(k) => {
            let a = x[0];
            match k {
                OpKind::Neg => a.wrapping_neg() & m,
                OpKind::Not => !a & m,
                OpKind::AndR => u128::from(a == m),
                OpKind::OrR => u128::from(a != 0),
                _ => u128::from(a.count_ones() % 2),
            }
        }
        P::Icmp(pr) => {
            let (a, b) = (x[0], x[1]);
            let (sa, sb) = (sx(a, w), sx(b, w));
            u128::from(match pr {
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
            })
        }
        P::Slice(low, n) => (x[0] >> low) & mask(n),
        P::Concat => (x[0] << ws[1]) | x[1],
        P::Replicate(n) => (0..n).fold(0, |v, _| (v << w) | x[0]),
        P::Ext(OpKind::Zext, _) => x[0],
        P::Ext(_, to) => sx(x[0], w) as u128 & mask(to),
        P::Mux => {
            if x[0] == 1 {
                x[1]
            } else {
                x[2]
            }
        }
        P::Onehot => {
            if x[0].count_ones() != 1 {
                return None;
            }
            x[1 + x[0].trailing_zeros() as usize]
        }
        P::Tristate => {
            if x[0] != 1 {
                return None;
            }
            x[1]
        }
    })
}

fn add(ir: &mut WordIr, m: WModuleId, spec: OpSpec<'_>) -> ValueId {
    let op = ir.add_op(m, spec, None, None).unwrap();
    ValueId::new(ir.op_results(op).start)
}

/// An operand of `w` bits: the input `input` with its bits in `dc` replaced by `dontcare`
/// pieces.
fn operand(ir: &mut WordIr, m: WModuleId, input: ValueId, w: u32, dc: u128) -> ValueId {
    if dc == 0 {
        return input;
    }
    let mut pieces = Vec::new();
    let mut hi = w;
    while hi > 0 {
        let is_dc = dc >> (hi - 1) & 1 == 1;
        let mut lo = hi - 1;
        while lo > 0 && (dc >> (lo - 1) & 1 == 1) == is_dc {
            lo -= 1;
        }
        let n = hi - lo;
        pieces.push(if is_dc {
            add(ir, m, OpSpec::DontCare { width: n })
        } else {
            add(
                ir,
                m,
                OpSpec::Slice {
                    a: input,
                    low: lo,
                    width: n,
                },
            )
        });
        hi = lo;
    }
    if pieces.len() == 1 {
        pieces[0]
    } else {
        add(
            ir,
            m,
            OpSpec::Nary {
                kind: OpKind::Concat,
                args: &pieces,
            },
        )
    }
}

/// Don't-care masks for operands of the widths `ws`, at most `MAX_DC` bits in all.
fn dc_masks(ws: &[u32], r: &mut Rng) -> Vec<u128> {
    let mut left = MAX_DC;
    ws.iter()
        .map(|w| {
            // A third of the operands are fully known.
            if r.below(3) == 0 {
                return 0;
            }
            let mut d = u128::from(r.next()) & u128::from(r.next()) & mask(*w);
            while d.count_ones() > left {
                d &= d - 1;
            }
            left -= d.count_ones();
            d
        })
        .collect()
}

/// Every completion of the bits `dc` of the values `x`.
fn completions(x: &[u128], dc: &[u128]) -> Vec<Vec<u128>> {
    let slots: Vec<(usize, u32)> = dc
        .iter()
        .enumerate()
        .flat_map(|(k, d)| {
            (0..128)
                .filter(move |b| d >> b & 1 == 1)
                .map(move |b| (k, b))
        })
        .collect();
    (0..1u64 << slots.len())
        .map(|c| {
            let mut v: Vec<u128> = x.iter().zip(dc).map(|(x, d)| x & !d).collect();
            for (i, (k, b)) in slots.iter().enumerate() {
                v[*k] |= u128::from(c >> i & 1) << b;
            }
            v
        })
        .collect()
}

/// Checks that every cared bit of `got` is the bit of every completion's reference, and that
/// nothing is cared about when a completion is undefined. Returns whether some bit is cared
/// about although an operand has a don't-care bit.
fn check(got: &Val, refs: &[Option<u128>], what: &str) -> bool {
    let care = num(&got.care);
    let value = num(&got.bits);
    assert_eq!(value & !care, 0, "{what}: don't-care bits are 0");
    if refs.iter().any(Option::is_none) {
        assert_eq!(care, 0, "{what}: an undefined completion allows any value");
        return false;
    }
    for r in refs.iter().flatten() {
        assert_eq!(
            r & care,
            value,
            "{what}: cared bits {care:#b} differ for {r:#b}"
        );
    }
    care != 0
}

#[test]
fn cared_bits_are_fixed_under_every_completion() {
    let mut runner = TestRunner::new(Config {
        cases: 4096,
        rng_seed: RngSeed::Fixed(0x0eba_1c4e),
        ..Config::default()
    });
    let seen = std::cell::RefCell::new([0u32; KINDS]);
    let partial = std::cell::Cell::new(0u32);
    runner
        .run(&(0..KINDS, 1u32..=6, any::<u64>()), |(i, w, seed)| {
            let mut r = Rng(seed);
            let p = op_of(i, w, &mut r);
            let ws = widths(p, w, &mut r);
            let x: Vec<u128> = ws.iter().map(|w| u128::from(r.next()) & mask(*w)).collect();
            let dc = dc_masks(&ws, &mut r);
            let mut ir = WordIr::new();
            let m = ir.add_module("t").unwrap();
            let ins: Vec<ValueId> = ws
                .iter()
                .enumerate()
                .map(|(k, w)| {
                    let name = format!("i{k}");
                    add(
                        &mut ir,
                        m,
                        OpSpec::Input {
                            name: &name,
                            width: *w,
                        },
                    )
                })
                .collect();
            let ops: Vec<ValueId> = ins
                .iter()
                .zip(&ws)
                .zip(&dc)
                .map(|((v, w), d)| operand(&mut ir, m, *v, *w, *d))
                .collect();
            let out = match p {
                P::Bin(kind) | P::Un(kind) => add(&mut ir, m, OpSpec::Nary { kind, args: &ops }),
                P::Concat => add(
                    &mut ir,
                    m,
                    OpSpec::Nary {
                        kind: OpKind::Concat,
                        args: &ops,
                    },
                ),
                P::Icmp(pred) => add(
                    &mut ir,
                    m,
                    OpSpec::Icmp {
                        pred,
                        a: ops[0],
                        b: ops[1],
                    },
                ),
                P::Slice(low, width) => add(
                    &mut ir,
                    m,
                    OpSpec::Slice {
                        a: ops[0],
                        low,
                        width,
                    },
                ),
                P::Replicate(count) => add(&mut ir, m, OpSpec::Replicate { a: ops[0], count }),
                P::Ext(kind, width) => add(
                    &mut ir,
                    m,
                    OpSpec::Ext {
                        kind,
                        a: ops[0],
                        width,
                    },
                ),
                P::Mux => add(
                    &mut ir,
                    m,
                    OpSpec::Mux {
                        sel: ops[0],
                        t: ops[1],
                        f: ops[2],
                    },
                ),
                P::Onehot => add(
                    &mut ir,
                    m,
                    OpSpec::OnehotMux {
                        sel: ops[0],
                        data: &ops[1..],
                    },
                ),
                P::Tristate => add(
                    &mut ir,
                    m,
                    OpSpec::Tristate {
                        en: ops[0],
                        data: ops[1],
                    },
                ),
            };
            let free: Vec<(ValueId, Bits)> = ins
                .iter()
                .zip(&ws)
                .zip(&x)
                .map(|((v, w), x)| (*v, bits(*w, *x)))
                .collect();
            let vals = eval_comb(&ir, m, &free).unwrap();
            let got = &vals.iter().find(|(v, _)| *v == out).unwrap().1;
            let refs: Vec<Option<u128>> = completions(&x, &dc)
                .iter()
                .map(|c| reference(p, c, &ws))
                .collect();
            let what = format!("{p:?} widths {ws:?} x {x:?} dc {dc:?}");
            let some = check(got, &refs, &what);
            if dc.iter().all(|d| *d == 0) {
                // Without a don't-care operand bit the value is known unless it is undefined.
                if let Some(r) = refs[0] {
                    assert_eq!(num(&got.care), mask(got.care.width()), "{what}");
                    assert_eq!(num(&got.bits), r, "{what}");
                }
            } else if some {
                partial.set(partial.get() + 1);
            }
            seen.borrow_mut()[i] += 1;
            Ok(())
        })
        .unwrap();
    assert!(seen.borrow().iter().all(|n| *n > 0), "{:?}", seen.borrow());
    // The rule is not vacuous: many cases keep some bits with a don't-care operand bit.
    assert!(partial.get() > 500, "{}", partial.get());
}

/// A module with a register (enable and a sync reset when flagged), a latch and a clock gate.
struct Seq {
    ir: WordIr,
    ins: Vec<ValueId>,
    rv: ValueId,
    reg: crate::OpId,
    latch: crate::OpId,
    gate: crate::OpId,
}

fn seq(w: u32, en: bool, reset: bool) -> Seq {
    let mut ir = WordIr::new();
    let m = ir.add_module("t").unwrap();
    let ins: Vec<ValueId> = [("clk", 1), ("d", w), ("e", 1), ("r", 1), ("te", 1)]
        .iter()
        .map(|(name, width)| {
            add(
                &mut ir,
                m,
                OpSpec::Input {
                    name,
                    width: *width,
                },
            )
        })
        .collect();
    let rv = add(&mut ir, m, OpSpec::Const(&bits(w, 0b10_1101)));
    let reg = ir
        .add_op(
            m,
            OpSpec::Reg {
                clk: ins[0],
                d: ins[1],
                en: en.then_some(ins[2]),
                reset: reset.then_some(Reset {
                    kind: ResetKind::Sync,
                    signal: ins[3],
                    value: rv,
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
                en: ins[2],
                d: ins[1],
            },
            None,
            None,
        )
        .unwrap();
    let gate = ir
        .add_op(
            m,
            OpSpec::ClockGate {
                clk: ins[0],
                en: ins[2],
                te: ins[4],
            },
            None,
            None,
        )
        .unwrap();
    Seq {
        ir,
        ins,
        rv,
        reg,
        latch,
        gate,
    }
}

fn val(w: u32, x: u128, dc: u128) -> Val {
    Val {
        bits: bits(w, x & !dc),
        care: bits(w, !dc),
    }
}

#[test]
fn next_state_cares_only_about_fixed_bits() {
    let mut runner = TestRunner::new(Config {
        cases: 2048,
        rng_seed: RngSeed::Fixed(0x05e9_c4e5),
        ..Config::default()
    });
    let partial = std::cell::Cell::new(0u32);
    runner
        .run(&(1u32..=6, 0u8..4, any::<u64>()), |(w, flags, seed)| {
            let mut r = Rng(seed);
            let (en, reset) = (flags & 1 != 0, flags & 2 != 0);
            let s = seq(w, en, reset);
            let reg_v = ValueId::new(s.ir.op_results(s.reg).start);
            let latch_v = ValueId::new(s.ir.op_results(s.latch).start);
            let gate_v = ValueId::new(s.ir.op_results(s.gate).start);
            // clk, d, e, r, te, rv, reg value, latch value, latched gate enable.
            let ws = [1, w, 1, 1, 1, w, w, w, 1];
            let x: Vec<u128> = ws.iter().map(|w| u128::from(r.next()) & mask(*w)).collect();
            let dc = dc_masks(&ws, &mut r);
            let ids = [
                s.ins[0], s.ins[1], s.ins[2], s.ins[3], s.ins[4], s.rv, reg_v, latch_v,
            ];
            let mut vals: Vec<(ValueId, Val)> = ids
                .iter()
                .enumerate()
                .map(|(k, v)| (*v, val(ws[k], x[k], dc[k])))
                .collect();
            vals.push((gate_v, Val::known(bits(1, 0))));
            vals.sort_by_key(|(v, _)| *v);
            let all = completions(&x, &dc);
            let what = format!("w {w} en {en} reset {reset} x {x:?} dc {dc:?}");
            let next = reg_next(&s.ir, s.reg, &vals).unwrap();
            let refs: Vec<Option<u128>> = all
                .iter()
                .map(|c| {
                    Some(if reset && c[3] == 1 {
                        c[5]
                    } else if en && c[2] == 0 {
                        c[6]
                    } else {
                        c[1]
                    })
                })
                .collect();
            if check(&next, &refs, &format!("reg {what}")) && dc.iter().any(|d| *d != 0) {
                partial.set(partial.get() + 1);
            }
            let open = latch_next(&s.ir, s.latch, &vals).unwrap();
            let refs: Vec<Option<u128>> = all
                .iter()
                .map(|c| Some(if c[2] == 1 { c[1] } else { c[7] }))
                .collect();
            check(&open, &refs, &format!("latch {what}"));
            let g = clock_gate_next(&s.ir, s.gate, &vals, &val(1, x[8], dc[8])).unwrap();
            let latched: Vec<Option<u128>> = all
                .iter()
                .map(|c| Some(if c[0] == 1 { c[8] } else { c[2] | c[4] }))
                .collect();
            check(&g.latched, &latched, &format!("gate latch {what}"));
            let out: Vec<Option<u128>> = all
                .iter()
                .zip(&latched)
                .map(|(c, l)| Some(c[0] & l.unwrap()))
                .collect();
            check(&g.out, &out, &format!("gate out {what}"));
            Ok(())
        })
        .unwrap();
    assert!(partial.get() > 200, "{}", partial.get());
}
