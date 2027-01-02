//! Each operator on all operands of small widths: the values against plain integer arithmetic,
//! and the rewriter and the circuits against the values.

use craft_bv::blast::Blaster;
use craft_bv::eval::{apply, eval};
use craft_bv::{Arena, Bv, Op, TermId};

const BINARY: [Op; 21] = [
    Op::And,
    Op::Or,
    Op::Xor,
    Op::Add,
    Op::Sub,
    Op::Mul,
    Op::Udiv,
    Op::Urem,
    Op::Sdiv,
    Op::Srem,
    Op::Smod,
    Op::Shl,
    Op::Lshr,
    Op::Ashr,
    Op::Eq,
    Op::Ult,
    Op::Ule,
    Op::Slt,
    Op::Sle,
    Op::Concat,
    Op::Concat,
];

fn width(op: Op, w: u32) -> u32 {
    match op {
        Op::Eq | Op::Ult | Op::Ule | Op::Slt | Op::Sle => 1,
        Op::Concat => 2 * w,
        _ => w,
    }
}

/// The operator on integers, written from the SMT-LIB definitions.
fn integer(op: Op, w: u32, a: i64, b: i64) -> i64 {
    let m = 1i64 << w;
    let s = |x: i64| if x >= m / 2 { x - m } else { x };
    let (sa, sb) = (s(a), s(b));
    let r = match op {
        Op::And => a & b,
        Op::Or => a | b,
        Op::Xor => a ^ b,
        Op::Add => a + b,
        Op::Sub => a - b,
        Op::Mul => a * b,
        Op::Udiv => {
            if b == 0 {
                m - 1
            } else {
                a / b
            }
        }
        Op::Urem => {
            if b == 0 {
                a
            } else {
                a % b
            }
        }
        Op::Sdiv if b == 0 => {
            if sa < 0 {
                1
            } else {
                -1
            }
        }
        Op::Sdiv => sa / sb,
        Op::Srem => {
            if b == 0 {
                a
            } else {
                sa % sb
            }
        }
        Op::Smod if b == 0 => a,
        Op::Smod => {
            sa - sb * sa.div_euclid(sb)
                + if sb < 0 && sa.rem_euclid(sb) != 0 {
                    sb
                } else {
                    0
                }
        }
        Op::Shl => {
            if b >= i64::from(w) {
                0
            } else {
                a << b
            }
        }
        Op::Lshr => {
            if b >= i64::from(w) {
                0
            } else {
                a >> b
            }
        }
        Op::Ashr => sa >> b.min(i64::from(w)),
        Op::Eq => i64::from(a == b),
        Op::Ult => i64::from(a < b),
        Op::Ule => i64::from(a <= b),
        Op::Slt => i64::from(sa < sb),
        Op::Sle => i64::from(sa <= sb),
        Op::Concat => a * m + b,
        _ => unreachable!(),
    };
    r.rem_euclid(1 << width(op, w))
}

#[test]
fn values_follow_integer_arithmetic() {
    for w in 1..=5 {
        for op in BINARY {
            for a in 0..1i64 << w {
                for b in 0..1i64 << w {
                    let (x, y) = (Bv::from_u64(w, a as u64), Bv::from_u64(w, b as u64));
                    let r = apply(op, width(op, w), 0, &[&x, &y]);
                    assert_eq!(
                        r.limbs()[0] as i64,
                        integer(op, w, a, b),
                        "{op:?} {w} {a} {b}"
                    );
                }
            }
        }
    }
}

/// Wide values agree with the same computation cut into the identities that define it.
#[test]
fn wide_values_keep_the_identities() {
    let mut s = 7;
    for w in [63, 64, 65, 127, 128, 129, 200, 256] {
        for _ in 0..200 {
            let mut r = || {
                let n = craft_core::rng::step(&mut s) % 5;
                let l = (0..4).map(|_| craft_core::rng::step(&mut s)).collect();
                let v = Bv::from_limbs(w, l);
                [
                    v.clone(),
                    v.lshr_by(w / 2),
                    Bv::ones(w),
                    Bv::one_hot(w, w - 1),
                    v.not(),
                ][n as usize]
                    .clone()
            };
            let (a, b) = (r(), r());
            let (q, m) = (a.udiv(&b), a.urem(&b));
            assert_eq!(q.mul(&b).add(&m), a);
            assert!(b.is_zero() || m.ult(&b));
            assert_eq!(a.sub(&b).add(&b), a);
            let k = (b.limbs()[0] % u64::from(w)) as u32;
            assert_eq!(a.shl_by(k), a.mul(&Bv::one_hot(w, k)));
            assert_eq!(a.lshr_by(k), a.udiv(&Bv::one_hot(w, k)));
            assert_eq!(a.concat(&b).extract(w, w), a);
            assert_eq!(a.concat(&b).extract(0, w), b);
            assert_eq!(a.ult(&b), !b.ult(&a) && a != b);
        }
    }
}

/// Every operator with a variable or a constant on each side, through the rewriter alone and
/// through the circuits.
#[test]
fn rewriter_and_circuits_follow_the_values() {
    for w in 1..=4u32 {
        let n = 1u64 << w;
        for op in BINARY {
            // `None` is the variable.
            let sides = || std::iter::once(None).chain((0..n).map(Some));
            for l in sides() {
                for r in sides() {
                    let mut a = Arena::default();
                    let (x, y) = (a.var("x", w), a.var("y", w));
                    let p = l.map_or(x, |v| a.small(w, v));
                    let q = r.map_or(y, |v| a.small(w, v));
                    let t = a.mk(op, width(op, w), 0, &[p, q]);
                    check(&a, t, w, |vx, vy| {
                        let p = l.map_or(vx.clone(), |v| Bv::from_u64(w, v));
                        let q = r.map_or(vy.clone(), |v| Bv::from_u64(w, v));
                        apply(op, width(op, w), 0, &[&p, &q])
                    });
                }
            }
            // The same variable on both sides.
            let mut a = Arena::default();
            let x = a.var("x", w);
            a.var("y", w);
            let t = a.mk(op, width(op, w), 0, &[x, x]);
            check(&a, t, w, |v, _| apply(op, width(op, w), 0, &[v, v]));
        }
    }
}

fn check(a: &Arena, t: TermId, w: u32, want: impl Fn(&Bv, &Bv) -> Bv) {
    let mut b = Blaster::default();
    b.blast(a, &[t]);
    let bits = b.bits(a, t).unwrap().to_vec();
    let inputs: Vec<_> = a
        .cone(&[t])
        .into_iter()
        .filter(|&v| a.node(v).op == Op::Var)
        .map(|v| (a.node(v).args[0] as usize, b.bits(a, v).unwrap().to_vec()))
        .collect();
    for x in 0..1u64 << w {
        for y in 0..1u64 << w {
            let v = [Bv::from_u64(w, x), Bv::from_u64(w, y)];
            let want = want(&v[0], &v[1]);
            assert_eq!(
                eval(a, &[t], &v)[0],
                want,
                "rewriter, {:?} {x} {y}",
                a.node(t)
            );
            let got = b.aig.eval(&bits, |e| {
                inputs.iter().any(|(k, bits)| {
                    bits.iter()
                        .position(|&i| i == e)
                        .is_some_and(|i| v[*k].bit(i as u32))
                })
            });
            for (i, g) in got.into_iter().enumerate() {
                assert_eq!(g, want.bit(i as u32), "circuit, {:?} {x} {y}", a.node(t));
            }
        }
    }
}
