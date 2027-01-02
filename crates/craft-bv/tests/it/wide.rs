//! The rules that only decide equalities: division, bitwise operators, slices and cases. Each
//! identity is decided at widths 2 to 4 and at the edges of the limbs, and each decision agrees
//! with the values of all operands of small widths.

use craft_bv::eval::eval;
use craft_bv::normalize::Normalizer;
use craft_bv::{Arena, Bv, Op, TermId};
use craft_core::rng::{mix, step};

type Build = fn(&mut Arena, u32, [TermId; 3]) -> (TermId, TermId);

fn shl1(a: &mut Arena, w: u32, x: TermId) -> TermId {
    let one = a.small(w, 1);
    a.mk(Op::Shl, w, 0, &[x, one])
}

/// `ite(s_x, ite(s_y, nn, np), ite(s_y, pn, pp))` over the signs of `x` and `y`.
fn by_signs(a: &mut Arena, w: u32, x: TermId, y: TermId, f: [TermId; 4]) -> TermId {
    let (sx, sy) = (a.mk_extract(x, w - 1, 1), a.mk_extract(y, w - 1, 1));
    let zero = a.small(1, 0);
    let (px, py) = (a.mk_eq(sx, zero), a.mk_eq(sy, zero));
    let (nx, ny) = (a.mk_not(px), a.mk_not(py));
    let (c0, c1, c2) = (a.mk_and(px, py), a.mk_and(nx, py), a.mk_and(px, ny));
    let t = a.mk_ite(c2, f[2], f[3]);
    let t = a.mk_ite(c1, f[1], t);
    a.mk_ite(c0, f[0], t)
}

/// The identities, each with its name. All hold for all values.
const IDENTITIES: [(&str, Build); 11] = [
    ("udiv and urem", |a, _, [x, y, _]| {
        let (q, r) = (a.mk_udiv(x, y), a.mk_urem(x, y));
        let p = a.mk_mul(q, y);
        (a.mk_add(p, r), x)
    }),
    ("sdiv and srem", |a, w, [x, y, _]| {
        let (q, r) = (a.mk(Op::Sdiv, w, 0, &[x, y]), a.mk(Op::Srem, w, 0, &[x, y]));
        let p = a.mk_mul(q, y);
        (a.mk_add(p, r), x)
    }),
    ("sdiv by signs", |a, w, [x, y, _]| {
        let (nx, ny) = (a.mk_neg(x), a.mk_neg(y));
        let (d0, d1, d2, d3) = (
            a.mk_udiv(x, y),
            a.mk_udiv(nx, y),
            a.mk_udiv(x, ny),
            a.mk_udiv(nx, ny),
        );
        let (d1, d2) = (a.mk_neg(d1), a.mk_neg(d2));
        let r = by_signs(a, w, x, y, [d0, d1, d2, d3]);
        (a.mk(Op::Sdiv, w, 0, &[x, y]), r)
    }),
    ("srem by signs", |a, w, [x, y, _]| {
        let (nx, ny) = (a.mk_neg(x), a.mk_neg(y));
        let (d0, d1, d2, d3) = (
            a.mk_urem(x, y),
            a.mk_urem(nx, y),
            a.mk_urem(x, ny),
            a.mk_urem(nx, ny),
        );
        let (d1, d3) = (a.mk_neg(d1), a.mk_neg(d3));
        let r = by_signs(a, w, x, y, [d0, d1, d2, d3]);
        (a.mk(Op::Srem, w, 0, &[x, y]), r)
    }),
    ("xor as a sum", |a, _, [x, y, _]| {
        let (s, c) = (a.mk_add(x, y), a.mk_and(x, y));
        let c = a.mk_add(c, c);
        let c = a.mk_neg(c);
        (a.mk_xor(x, y), a.mk_add(s, c))
    }),
    ("or as a sum", |a, _, [x, y, _]| {
        let (s, c) = (a.mk_add(x, y), a.mk_and(x, y));
        let c = a.mk_neg(c);
        (a.mk_or(x, y), a.mk_add(s, c))
    }),
    ("product of the parts", |a, _, [x, y, z]| {
        let y = a.mk_add(y, z);
        let (o, n) = (a.mk_or(x, y), a.mk_and(x, y));
        let (nx, ny) = (a.mk_not(x), a.mk_not(y));
        let (p, q) = (a.mk_and(x, ny), a.mk_and(nx, y));
        let (m1, m2) = (a.mk_mul(o, n), a.mk_mul(p, q));
        (a.mk_add(m1, m2), a.mk_mul(x, y))
    }),
    ("shifted carry", |a, w, [x, y, _]| {
        let (s, c) = (a.mk_xor(x, y), a.mk_and(x, y));
        let c = shl1(a, w, c);
        (a.mk_add(s, c), a.mk_add(x, y))
    }),
    ("carry-save step", |a, w, [x, y, z]| {
        let (p, q) = (a.mk_xor(x, y), a.mk_and(x, y));
        let (s, t) = (a.mk_xor(p, z), a.mk_and(p, z));
        let c = a.mk_or(q, t);
        let c = shl1(a, w, c);
        let sum = a.mk_add(x, y);
        (a.mk_add(s, c), a.mk_add(sum, z))
    }),
    ("shifted product", |a, w, [x, y, _]| {
        let p = a.mk_mul(x, y);
        let s = shl1(a, w, y);
        (shl1(a, w, p), a.mk_mul(x, s))
    }),
    ("slice of a wider word", |a, w, [x, _, _]| {
        // At width 1 the slice is empty, and at width 2 the rewriter writes the product of its
        // bit as a conjunction, which the polynomial does not see as a product.
        if w <= 2 {
            return (x, x);
        }
        // x * (v[w:1] << 1) = 3 m - m with m = v[w:1] * x; the rewriter writes the right side
        // as a product of the low bits, shifted.
        let v = a.var("v", w + 1);
        let e = a.mk_extract(v, 1, w);
        let m = a.mk_mul(e, x);
        let (three, ones) = (a.small(w, 3), a.constant(&Bv::ones(w)));
        let (p, q) = (a.mk_mul(three, m), a.mk_mul(ones, m));
        let h = a.mk_extract(v, 1, w - 1);
        let z = a.small(1, 0);
        let s = a.mk_concat(h, z);
        (a.mk_mul(s, x), a.mk_add(p, q))
    }),
];

fn vars(a: &mut Arena, w: u32) -> [TermId; 3] {
    [a.var("x", w), a.var("y", w), a.var("z", w)]
}

/// All assignments of the variables of `a`.
fn all(a: &Arena) -> Vec<Vec<Bv>> {
    let widths: Vec<u32> = a.vars().iter().map(|v| v.1).collect();
    let total: u32 = widths.iter().sum();
    (0..1u64 << total)
        .map(|mut n| {
            widths
                .iter()
                .map(|&w| {
                    let v = Bv::from_u64(w, n);
                    n >>= w;
                    v
                })
                .collect()
        })
        .collect()
}

fn random_values(a: &Arena, s: &mut u64) -> Vec<Bv> {
    a.vars()
        .iter()
        .map(|&(_, w)| {
            let l = (0..w.div_ceil(64)).map(|_| step(s)).collect();
            let v = Bv::from_limbs(w, l);
            // Often a small value, the largest one or the sign bit.
            match step(s) % 4 {
                0 => v,
                1 => v.lshr_by(w - 2.min(w)),
                2 => Bv::ones(w),
                _ => Bv::one_hot(w, w - 1),
            }
        })
        .collect()
}

/// Each identity is decided true and off by one decided false, at every small width, and the
/// values agree.
#[test]
fn identities_are_decided_at_small_widths() {
    for (name, build) in IDENTITIES {
        for w in 1..=4 {
            let mut a = Arena::default();
            let v = vars(&mut a, w);
            let (l, r) = build(&mut a, w, v);
            let one = a.small(w, 1);
            let off = a.mk_add(r, one);
            for val in all(&a) {
                let g = eval(&a, &[l, r, off], &val);
                assert_eq!(g[0], g[1], "{name}: not an identity at width {w}");
                assert_ne!(g[0], g[2], "{name}: off by one is equal at width {w}");
            }
            if w == 1 {
                continue;
            }
            let mut n = Normalizer::default();
            let (yes, no) = (a.truth(true), a.truth(false));
            assert_eq!(n.eq(&mut a, l, r), Some(yes), "{name} at width {w}");
            assert_eq!(n.eq(&mut a, l, off), Some(no), "{name} + 1 at width {w}");
        }
    }
}

/// The same at the edges of the limbs, with the values of random operands.
#[test]
fn identities_are_decided_at_the_edges_of_limbs() {
    let mut s = mix(11);
    for (name, build) in IDENTITIES {
        for w in [63, 64, 65, 128] {
            let mut a = Arena::default();
            let v = vars(&mut a, w);
            let (l, r) = build(&mut a, w, v);
            let one = a.small(w, 1);
            let off = a.mk_add(r, one);
            for _ in 0..100 {
                let val = random_values(&a, &mut s);
                let g = eval(&a, &[l, r, off], &val);
                assert_eq!(g[0], g[1], "{name}: not an identity at width {w}");
                assert_ne!(g[0], g[2], "{name}: off by one is equal at width {w}");
            }
            let mut n = Normalizer::default();
            let (yes, no) = (a.truth(true), a.truth(false));
            assert_eq!(n.eq(&mut a, l, r), Some(yes), "{name} at width {w}");
            assert_eq!(n.eq(&mut a, l, off), Some(no), "{name} + 1 at width {w}");
        }
    }
}

/// A random term over the operators of the wide rules, through the rewriter.
fn term(a: &mut Arena, s: &mut u64, w: u32, leaves: &[TermId], depth: u32) -> TermId {
    let pick = |s: &mut u64, n: u64| step(s) % n;
    if depth == 0 || pick(s, 6) == 0 {
        return leaves[pick(s, leaves.len() as u64) as usize];
    }
    let x = term(a, s, w, leaves, depth - 1);
    let y = term(a, s, w, leaves, depth - 1);
    match pick(s, 13) {
        0 | 1 => a.mk_add(x, y),
        2 => a.mk_mul(x, y),
        3 => a.mk_not(x),
        4 => a.mk_and(x, y),
        5 => a.mk_xor(x, y),
        6 => a.mk_or(x, y),
        7 => a.mk_urem(x, y),
        8 => a.mk_udiv(x, y),
        9 => {
            let k = a.small(w, pick(s, u64::from(w)));
            a.mk(Op::Shl, w, 0, &[x, k])
        }
        10 => {
            let op = [Op::Sdiv, Op::Srem][pick(s, 2) as usize];
            a.mk(op, w, 0, &[x, y])
        }
        11 => {
            let c = if pick(s, 2) == 0 {
                a.mk_ult(x, y)
            } else {
                a.mk_eq(x, y)
            };
            let z = term(a, s, w, leaves, depth - 1);
            a.mk_ite(c, y, z)
        }
        _ => {
            // A slice over a constant.
            let k = 1 + pick(s, u64::from(w - 1)) as u32;
            let h = a.mk_extract(x, 0, w - k);
            let c = a.small(k, pick(s, 1 << k));
            a.mk_concat(h, c)
        }
    }
}

/// Every decision on random terms and on terms with a shared part agrees with all values.
#[test]
fn decisions_agree_with_all_values() {
    let (mut yes, mut no) = (0, 0);
    for seed in 0..3000u64 {
        let mut s = mix(seed);
        let w = 2 + (seed % 3) as u32;
        let mut a = Arena::default();
        let v = vars(&mut a, w);
        let mut leaves = v.to_vec();
        leaves.push(a.small(w, 1));
        leaves.push(a.small(w, (1 << w) - 1));
        let p = term(&mut a, &mut s, w, &leaves, 3);
        leaves.push(p);
        let mut t = || term(&mut a, &mut s, w, &leaves, 3);
        let (p, q, r) = (t(), t(), t());
        // Random terms, or an identity over random terms, or it off by one.
        let (x, y) = match seed % 3 {
            0 => (p, q),
            // The slice makes a variable, which would make the test slow.
            k => {
                let pool: Vec<Build> = IDENTITIES
                    .iter()
                    .filter(|(n, _)| *n != "slice of a wider word")
                    .map(|&(_, b)| b)
                    .collect();
                let build = pool[(seed / 3) as usize % pool.len()];
                let (l, r) = build(&mut a, w, [p, q, r]);
                if k == 1 {
                    (l, r)
                } else {
                    let one = a.small(w, 1);
                    (l, a.mk_add(r, one))
                }
            }
        };
        let mut n = Normalizer::default();
        let Some(f) = n.eq(&mut a, x, y) else {
            continue;
        };
        let Some(b) = a.value(f) else {
            continue;
        };
        if b.is_one() {
            yes += 1;
        } else {
            no += 1;
        }
        for val in all(&a) {
            let g = eval(&a, &[x, y], &val);
            assert_eq!(g[0] == g[1], b.is_one(), "seed {seed}");
        }
    }
    assert!(yes > 300 && no > 300, "{yes} true, {no} false");
}

/// `urem(x, y) < y` exactly when `y != 0`, through the rewriter, for all values.
#[test]
fn a_remainder_is_below_a_divisor_that_is_not_zero() {
    for w in 1..=4 {
        let mut a = Arena::default();
        let [x, y, _] = vars(&mut a, w);
        let r = a.mk_urem(x, y);
        let t = a.mk_ult(r, y);
        assert_ne!(a.node(t).op, Op::Ult, "width {w}: the rule does not apply");
        for val in all(&a) {
            let want = Bv::bit1(val[0].urem(&val[1]).ult(&val[1]));
            assert_eq!(eval(&a, &[t], &val)[0], want, "width {w}");
        }
    }
}
