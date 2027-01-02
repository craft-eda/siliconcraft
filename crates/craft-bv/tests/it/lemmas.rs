//! The lemmas of the abstraction, against the operators they are about.

use craft_bv::abstraction::{Lemma, lemmas};
use craft_bv::eval::{apply, eval};
use craft_bv::{Arena, Bv, Op};

const OPS: [Op; 3] = [Op::Mul, Op::Udiv, Op::Urem];

/// The orders of the operands of a lemma: both for the commutative operator.
fn orders(op: Op) -> &'static [bool] {
    if op == Op::Mul {
        &[false, true]
    } else {
        &[false]
    }
}

fn real(op: Op, x: &Bv, s: &Bv) -> Bv {
    apply(op, x.width(), 0, &[x, s])
}

fn holds(l: &Lemma, swap: bool, x: &Bv, s: &Bv, t: &Bv) -> bool {
    if swap {
        l.holds(s, x, t)
    } else {
        l.holds(x, s, t)
    }
}

/// The lemma holds for the real result of every pair of operands of a width.
fn always(op: Op, l: &Lemma, w: u32) -> bool {
    let all = 1u64 << w;
    orders(op).iter().all(|&swap| {
        (0..all).all(|a| {
            (0..all).all(|b| {
                let (x, s) = (Bv::from_u64(w, a), Bv::from_u64(w, b));
                holds(l, swap, &x, &s, &real(op, &x, &s))
            })
        })
    })
}

/// Some wrong result violates the lemma.
fn refuted(op: Op, l: &Lemma, w: u32) -> bool {
    let all = 1u64 << w;
    (0..all).any(|a| {
        (0..all).any(|b| {
            let (x, s) = (Bv::from_u64(w, a), Bv::from_u64(w, b));
            let good = real(op, &x, &s);
            (0..all).any(|c| {
                let t = Bv::from_u64(w, c);
                t != good && !l.holds(&x, &s, &t)
            })
        })
    })
}

#[test]
fn every_lemma_holds_for_the_real_operator_from_its_width_on() {
    for op in OPS {
        for l in lemmas(op) {
            for w in l.min_width..=6 {
                assert!(
                    always(op, l, w),
                    "{} is false for {op:?} at width {w}",
                    l.name
                );
            }
        }
    }
}

#[test]
fn the_width_of_a_lemma_is_the_smallest_for_which_it_holds() {
    for op in OPS {
        for l in lemmas(op) {
            if l.min_width > 1 {
                assert!(
                    !always(op, l, l.min_width - 1),
                    "{} also holds at width {}",
                    l.name,
                    l.min_width - 1
                );
            }
        }
    }
}

#[test]
fn every_lemma_is_violated_by_some_wrong_result() {
    for op in OPS {
        for l in lemmas(op) {
            for w in l.min_width.max(3)..=5 {
                assert!(refuted(op, l, w), "{} says nothing at width {w}", l.name);
            }
        }
    }
}

/// The values of a wide width that the lemmas are most likely to get wrong.
fn special(w: u32) -> Vec<Bv> {
    let mut v = vec![
        Bv::zero(w),
        Bv::ones(w),
        Bv::from_u64(w, 1),
        Bv::from_u64(w, 2),
    ];
    for i in [0, 1, w / 2, w - 1] {
        let p = Bv::one_hot(w, i);
        v.extend([
            p.clone(),
            p.neg(),
            p.sub(&Bv::from_u64(w, 1)),
            p.add(&Bv::from_u64(w, 1)),
        ]);
    }
    let mut state = u64::from(w) | 1;
    for _ in 0..6 {
        let limbs = (0..w.div_ceil(64))
            .map(|_| {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                state
            })
            .collect();
        v.push(Bv::from_limbs(w, limbs));
    }
    v.sort_by_key(|b| format!("{b}"));
    v.dedup();
    v
}

#[test]
fn every_lemma_holds_for_structured_wide_operands() {
    for w in [7, 8, 33, 64, 65, 130] {
        let vals = special(w);
        for op in OPS {
            for l in lemmas(op) {
                for x in &vals {
                    for s in &vals {
                        for &swap in orders(op) {
                            let t = real(op, x, s);
                            assert!(
                                holds(l, swap, x, s, &t),
                                "{} is false for {op:?} at width {w}: x {x} s {s}",
                                l.name
                            );
                        }
                    }
                }
            }
        }
    }
}

/// The lemma on terms has the value of the lemma on values.
#[test]
fn a_lemma_on_terms_is_the_lemma_on_values() {
    let w = 4;
    let mut a = Arena::default();
    let (x, s, t) = (a.var("x", w), a.var("s", w), a.var("t", w));
    for op in OPS {
        for l in lemmas(op) {
            for (p, q, r) in (0..16u64)
                .flat_map(|p| (0..16).flat_map(move |q| [(p, q, 0), (p, q, 5), (p, q, 15)]))
            {
                let (vx, vs, vt) = (Bv::from_u64(w, p), Bv::from_u64(w, q), Bv::from_u64(w, r));
                let Some(i) = l.instance(&vx, &vs) else {
                    continue;
                };
                let term = l.term(&i, &mut a, x, s, t);
                let got = eval(&a, &[term], &[vx.clone(), vs.clone(), vt.clone()]).remove(0);
                assert_eq!(got.is_one(), l.holds_in(&i, &vx, &vs, &vt), "{}", l.name);
            }
        }
    }
}
