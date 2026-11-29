//! NPN classification of truth tables of at most 6 variables.
//!
//! Two functions are NPN-equivalent when one is formed from the other by negating inputs,
//! permuting inputs and negating the output (Burch and Long, ICCAD 1992, section 2). A function is a `u64`:
//! bit `r` is the value for the row `r`, where variable `i` is bit `i` of `r`, and only the low
//! `2^k` bits are used.
//!
//! The canonical form of a function is the smallest `u64` in its class, found by trying every
//! transform. The tries are cheap: the permutations come from an adjacent-swap sequence
//! (Steinhaus-Johnson-Trotter order), the input negations from a Gray code, and each step is
//! a constant number of word operations on the table.

#![allow(
    clippy::many_single_char_names,
    reason = "truth-table notation: f and g are functions, k the variable count, t a transform"
)]

use std::sync::OnceLock;

/// The most variables of a function.
pub const MAX_VARS: usize = 6;

/// The mask of the used bits of a function of `k` variables.
#[must_use]
pub fn mask(k: u8) -> u64 {
    if k >= 6 {
        u64::MAX
    } else {
        (1u64 << (1u32 << k)) - 1
    }
}

/// An NPN transform of a function of `k` variables: `g = apply(f, k, t)` is
/// `g(y) = out_neg ^ f(z)` with `z[i] = y[perm[i]] ^ in_neg[i]`. Entries of `perm` from `k` on
/// are the identity, and `in_neg` has no bit from `k` on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Transform {
    /// Input `i` of `f` is fed by input `perm[i]` of `g`.
    pub perm: [u8; MAX_VARS],
    /// Bit `i` negates input `i` of `f`.
    pub in_neg: u8,
    /// The output is negated.
    pub out_neg: bool,
}

impl Transform {
    /// The transform that changes nothing.
    #[must_use]
    pub fn identity() -> Transform {
        Transform {
            perm: [0, 1, 2, 3, 4, 5],
            in_neg: 0,
            out_neg: false,
        }
    }
}

/// The variable masks: `VAR[i]` has the rows where variable `i` is 0.
const ZERO: [u64; MAX_VARS] = [
    0x5555_5555_5555_5555,
    0x3333_3333_3333_3333,
    0x0F0F_0F0F_0F0F_0F0F,
    0x00FF_00FF_00FF_00FF,
    0x0000_FFFF_0000_FFFF,
    0x0000_0000_FFFF_FFFF,
];

/// `t` with variable `i` negated: `t'(x) = t(x ^ e_i)`.
fn flip(t: u64, i: usize) -> u64 {
    let s = 1u32 << i;
    ((t & ZERO[i]) << s) | ((t >> s) & ZERO[i])
}

/// `t` with variables `i` and `i + 1` exchanged.
fn swap_adjacent(t: u64, i: usize) -> u64 {
    // Rows with variable `i` at 1 and variable `i + 1` at 0 move up by `1 << i` rows.
    let a = !ZERO[i] & ZERO[i + 1];
    let s = 1u32 << i;
    (t & !(a | (a << s))) | ((t & a) << s) | ((t >> s) & a)
}

/// The swap positions that visit every permutation of `n` items once: swapping items `j` and
/// `j + 1` for each entry, `n! - 1` entries.
fn swaps(n: usize) -> Vec<u8> {
    if n <= 1 {
        return Vec::new();
    }
    let sub = swaps(n - 1);
    let top = u8::try_from(n - 1).unwrap_or(u8::MAX);
    let mut out = Vec::new();
    for b in 0..=sub.len() {
        // The largest item moves across, down on even blocks and up on odd ones.
        if b % 2 == 0 {
            out.extend((0..top).rev());
        } else {
            out.extend(0..top);
        }
        if let Some(&j) = sub.get(b) {
            // After an even block the largest item sits at the front.
            out.push(if b % 2 == 0 { j + 1 } else { j });
        }
    }
    out
}

fn swap_table() -> &'static [Vec<u8>; MAX_VARS + 1] {
    static T: OnceLock<[Vec<u8>; MAX_VARS + 1]> = OnceLock::new();
    T.get_or_init(|| std::array::from_fn(swaps))
}

/// The function `f` of `k` variables under `t`, by the definition (one row at a time). It is
/// the reference of the fast search.
#[must_use]
pub fn apply(f: u64, k: u8, t: &Transform) -> u64 {
    let mut g = 0u64;
    for y in 0..(1u32 << k) {
        let mut z = 0u32;
        for i in 0..usize::from(k) {
            let bit = ((y >> t.perm[i]) & 1) ^ u32::from((t.in_neg >> i) & 1);
            z |= bit << i;
        }
        let v = ((f >> z) & 1) ^ u64::from(t.out_neg);
        g |= v << y;
    }
    g
}

/// The canonical form of `f` (the smallest function of its class) and a transform that gives
/// it: `apply(f, k, &t) == canon`. The transform is the first one in a fixed order that gives
/// the smallest function, so the result never depends on anything but `f` and `k`.
///
/// # Panics
/// Never for `k <= 6`; a larger `k` is clamped.
#[must_use]
pub fn canonical(f: u64, k: u8) -> (u64, Transform) {
    let (c, mut all) = search(f, k, false);
    (c, all.swap_remove(0))
}

/// The canonical form of `f` and every transform that gives it, in the order of the search:
/// the first is the one [`canonical`] returns. Each transform is visited once, so the list has
/// no repeats. The transforms differ by the symmetries of `f` (a swap of two
/// inputs that leaves `f` as it is, the negation of an input together with the output for an
/// XOR, and so on), so a function without symmetry has one transform.
///
/// # Panics
/// Never for `k <= 6`; a larger `k` is clamped.
#[must_use]
pub fn canonical_all(f: u64, k: u8) -> (u64, Vec<Transform>) {
    search(f, k, true)
}

/// An NPN invariant of the function `f` of `k` variables: every function of a class has the
/// signature of the class, so a function whose signature no class has is in none of them, and
/// the search of [`canonical`] can be skipped. It packs the number of rows set and, for each
/// variable, the rows set with the variable at 0 and at 1 as an unordered pair (an input
/// negation swaps them), the pairs sorted (a permutation reorders them); the signature is the
/// smaller of those of `f` and of its complement (an output negation). Twelve popcounts.
#[must_use]
pub fn signature(f: u64, k: u8) -> u128 {
    let k = k.min(6);
    let m = mask(k);
    let one = |g: u64| -> u128 {
        let g = g & m;
        let mut pairs = [(0u32, 0u32); MAX_VARS];
        for (i, p) in pairs.iter_mut().enumerate().take(usize::from(k)) {
            let z = (g & ZERO[i]).count_ones();
            let o = (g & !ZERO[i]).count_ones();
            *p = (z.min(o), z.max(o));
        }
        let pairs = &mut pairs[..usize::from(k)];
        pairs.sort_unstable();
        pairs.iter().fold(u128::from(g.count_ones()), |s, &(a, b)| {
            s << 14 | u128::from(a) << 7 | u128::from(b)
        })
    };
    one(f).min(one(!f))
}

/// A per-thread count of the transforms that [`canonical`] and [`canonical_all`] try, so a test
/// bounds the cost of the search without a clock. Counting exists in test builds and with the
/// feature `count-steps` only.
#[doc(hidden)]
pub mod work {
    #[cfg(any(test, feature = "count-steps"))]
    thread_local! {
        pub(super) static STEPS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    }

    /// The transforms tried on this thread so far (counting builds only).
    #[cfg(any(test, feature = "count-steps"))]
    #[must_use]
    pub fn steps() -> u64 {
        STEPS.with(std::cell::Cell::get)
    }

    #[inline]
    pub(super) fn step() {
        #[cfg(any(test, feature = "count-steps"))]
        STEPS.with(|s| s.set(s.get() + 1));
    }
}

fn search(f: u64, k: u8, all: bool) -> (u64, Vec<Transform>) {
    let k = k.min(6);
    let kk = usize::from(k);
    let m = mask(k);
    let mut t = f & m;
    let mut cur = Transform::identity();
    let mut best = (u64::MAX, Vec::<Transform>::new());
    let mut consider = |t: u64, cur: &Transform| {
        work::step();
        for out in [false, true] {
            let v = if out { !t & m } else { t };
            let tr = Transform {
                out_neg: out,
                ..*cur
            };
            if v < best.0 {
                best = (v, vec![tr]);
            } else if all && v == best.0 {
                best.1.push(tr);
            }
        }
    };
    consider(t, &cur);
    let negs = 1u32 << kk;
    let perms = swap_table()[kk].len() + 1;
    for p in 0..perms {
        // Every input negation of the current permutation, in Gray-code order.
        for step in 1..negs {
            let j = step.trailing_zeros() as usize;
            t = flip(t, j);
            for i in 0..kk {
                if usize::from(cur.perm[i]) == j {
                    cur.in_neg ^= 1 << i;
                }
            }
            consider(t, &cur);
        }
        // The Gray code ends at one negation away from where it began; close the cycle so the
        // next permutation starts from the same negations.
        if kk > 0 {
            let j = kk - 1;
            t = flip(t, j);
            for i in 0..kk {
                if usize::from(cur.perm[i]) == j {
                    cur.in_neg ^= 1 << i;
                }
            }
        }
        if let Some(&j) = swap_table()[kk].get(p) {
            let j = usize::from(j);
            t = swap_adjacent(t, j);
            for i in 0..kk {
                let q = usize::from(cur.perm[i]);
                if q == j {
                    cur.perm[i] = u8::try_from(j + 1).unwrap_or(0);
                } else if q == j + 1 {
                    cur.perm[i] = u8::try_from(j).unwrap_or(0);
                }
            }
            consider(t, &cur);
        }
    }
    best
}

/// How a cell function `c` stands to a target `f` of the same class: the inputs, input
/// negations and output negation that give `f` from `c`.
///
/// `canon_c = apply(c, k, from_cell)` and `canon_f = apply(f, k, from_target)` are equal. The
/// result is a transform `t` with `apply(c, k, &t) == f`: input `i` of the cell is fed by
/// input `t.perm[i]` of the target, negated when bit `i` of `t.in_neg` is set, and the output
/// is negated when `t.out_neg` is set.
#[must_use]
pub fn between(from_cell: &Transform, from_target: &Transform, k: u8) -> Transform {
    let kk = usize::from(k);
    let mut inverse = [0u8; MAX_VARS];
    for i in 0..MAX_VARS {
        inverse[usize::from(from_target.perm[i])] = u8::try_from(i).unwrap_or(0);
    }
    let mut out = Transform::identity();
    out.out_neg = from_cell.out_neg ^ from_target.out_neg;
    for i in 0..kk {
        let p = inverse[usize::from(from_cell.perm[i])];
        out.perm[i] = p;
        let neg = ((from_cell.in_neg >> i) ^ (from_target.in_neg >> p)) & 1;
        out.in_neg |= neg << i;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The transforms the search tries for `f`.
    fn tried(f: u64, k: u8) -> u64 {
        let before = work::STEPS.with(std::cell::Cell::get);
        let _ = canonical_all(f, k);
        work::STEPS.with(std::cell::Cell::get) - before
    }

    #[test]
    fn search_tries_each_transform_once() {
        // k! permutations times 2^k input negations; the output negation is tried inside each.
        let fact = [1u64, 1, 2, 6, 24, 120, 720];
        let parity =
            |k: u32| (0..1u64 << k).fold(0u64, |t, r| t | u64::from(r.count_ones() % 2 == 1) << r);
        let and = |k: u32| 1u64 << ((1u64 << k) - 1);
        for k in 1..=6u8 {
            let want = fact[usize::from(k)] << k;
            // A function with many symmetries and one with few cost the same.
            assert_eq!(tried(parity(u32::from(k)), k), want, "parity, k {k}");
            assert_eq!(tried(and(u32::from(k)), k), want, "and, k {k}");
        }
    }

    #[test]
    #[allow(
        clippy::cast_possible_truncation,
        reason = "random draws reduced below 7"
    )]
    fn the_signature_is_the_same_over_a_class() {
        // Every transform of a function keeps its signature, so the filter never drops a
        // function of a class; functions of different weight have different signatures.
        let mut s = 0x1234_5678_9abc_def0u64;
        let mut next = || {
            s ^= s << 13;
            s ^= s >> 7;
            s ^= s << 17;
            s
        };
        for k in 1..=6u8 {
            for _ in 0..300 {
                let f = next() & mask(k);
                let mut perm = [0u8, 1, 2, 3, 4, 5];
                for i in (1..usize::from(k)).rev() {
                    perm.swap(i, (next() % (i as u64 + 1)) as usize);
                }
                let t = Transform {
                    perm,
                    in_neg: (next() as u8) & ((1u16 << k) - 1) as u8,
                    out_neg: next() & 1 == 1,
                };
                let g = apply(f, k, &t);
                assert_eq!(signature(g, k), signature(f, k), "k {k} f {f:#x} t {t:?}");
                assert_eq!(signature(canonical(f, k).0, k), signature(f, k));
            }
        }
        assert_ne!(signature(0b1000, 2), signature(0b0110, 2), "AND and XOR");
        assert_ne!(
            signature(0b1110_1000, 3),
            signature(0b1000_0000, 3),
            "majority and AND"
        );
    }

    #[test]
    fn swap_sequences_visit_every_permutation_once() {
        let fact = [1usize, 1, 2, 6, 24, 120, 720];
        for (n, &count) in fact.iter().enumerate().skip(1) {
            let s = swaps(n);
            assert_eq!(s.len() + 1, count, "n = {n}");
            let mut p: Vec<usize> = (0..n).collect();
            let mut seen = std::collections::BTreeSet::new();
            seen.insert(p.clone());
            for &j in &s {
                p.swap(usize::from(j), usize::from(j) + 1);
                assert!(seen.insert(p.clone()), "n = {n}: repeated {p:?}");
            }
            assert_eq!(seen.len(), count);
        }
    }

    #[test]
    fn word_operations_equal_the_definition() {
        let mut x = 0x9E37_79B9_7F4A_7C15u64;
        for _ in 0..200 {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            for k in 1..=6u8 {
                let f = x & mask(k);
                for i in 0..usize::from(k) {
                    let mut t = Transform::identity();
                    t.in_neg = 1 << i;
                    assert_eq!(flip(f, i), apply(f, k, &t), "flip {i} of k = {k}");
                    if i + 1 < usize::from(k) {
                        let mut t = Transform::identity();
                        t.perm.swap(i, i + 1);
                        assert_eq!(swap_adjacent(f, i), apply(f, k, &t), "swap {i} of k = {k}");
                    }
                }
            }
        }
    }

    #[test]
    fn canonical_transform_gives_the_canonical_form() {
        let mut x = 0x2545_F491_4F6C_DD1Du64;
        for _ in 0..50 {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            for k in 0..=6u8 {
                let f = x & mask(k);
                let (c, t) = canonical(f, k);
                assert_eq!(apply(f, k, &t), c, "k = {k}");
                assert!(c <= f && c <= !f & mask(k));
            }
        }
    }
}
