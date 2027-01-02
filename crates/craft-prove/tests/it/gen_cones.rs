//! Generated cones: random logic against a rewritten copy of it, and its values on every
//! assignment.
#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    reason = "tests unwrap, and a, b, x, y name literals"
)]

use craft_prove::{Cone, Goal, Lit};
use craft_sim::{GOLDEN, mix};

/// A seeded stream.
pub(crate) struct Rng(pub(crate) u64);

impl Rng {
    /// A number below `n`.
    pub(crate) fn below(&mut self, n: usize) -> usize {
        self.0 = self.0.wrapping_add(GOLDEN);
        usize::try_from(mix(self.0) >> 33).unwrap() % n
    }

    pub(crate) fn flip(&mut self) -> bool {
        self.below(2) == 1
    }
}

/// `a & b` or `a ^ b` in another form, with the operands swapped.
pub(crate) fn rewritten(c: &mut Cone, r: &mut Rng, xor: bool, a: Lit, b: Lit) -> Lit {
    if xor {
        match r.below(3) {
            0 => !c.xor(b, !a).unwrap(),
            // (a & !b) | (!a & b)
            1 => {
                let (p, q) = (c.and(a, !b).unwrap(), c.and(!a, b).unwrap());
                !c.and(!p, !q).unwrap()
            }
            // (a | b) & !(a & b)
            _ => {
                let (p, q) = (c.and(!a, !b).unwrap(), c.and(a, b).unwrap());
                c.and(!p, !q).unwrap()
            }
        }
    } else {
        match r.below(3) {
            0 => c.and(b, a).unwrap(),
            // a & !(a & !b)
            1 => {
                let p = c.and(a, !b).unwrap();
                c.and(a, !p).unwrap()
            }
            // (a ^ b) removed from (a | b)
            _ => {
                let (p, q) = (c.xor(a, b).unwrap(), c.and(!a, !b).unwrap());
                c.and(!q, !p).unwrap()
            }
        }
    }
}

/// `!(a ^ b)` as four NAND gates, a form that the comparison of parities does not read, so that a
/// parity made of it needs a search.
pub(crate) fn nands(c: &mut Cone, a: Lit, b: Lit) -> Lit {
    let m = !c.and(a, b).unwrap();
    let (p, q) = (c.and(a, m).unwrap(), c.and(b, m).unwrap());
    c.and(!p, !q).unwrap()
}

/// A cone of `gates` random gates over `leaves` leaves, and on the second side the same logic
/// rewritten gate by gate. One goal for each of `outs` gates of the first side and its copy, the
/// last ones first. The gates of the copy in `wrong` (by the number of the gate) have a
/// complemented operand.
pub(crate) fn random(
    seed: u64,
    leaves: u32,
    (gates, outs): (usize, usize),
    wrong: &[usize],
) -> (Cone, Vec<Goal>) {
    let mut r = Rng(seed);
    let mut c = Cone::new(leaves, 4 * gates);
    let x: Vec<Lit> = (0..leaves).map(|i| c.leaf(i).unwrap()).collect();
    let mut ops: Vec<(bool, usize, bool, usize, bool)> = Vec::new();
    let mut a = x.clone();
    for _ in 0..gates {
        // Recent nodes are picked more often, so the logic is deep.
        let mut pick = |n: usize| {
            if r.below(3) == 0 {
                r.below(n)
            } else {
                n - 1 - r.below(n.min(6))
            }
        };
        let (i, j) = (pick(a.len()), pick(a.len()));
        let op = (r.below(3) == 0, i, r.flip(), j, r.flip());
        let (p, q) = (a[op.1].flip(op.2), a[op.3].flip(op.4));
        a.push(if op.0 { c.xor(p, q) } else { c.and(p, q) }.unwrap());
        ops.push(op);
    }
    c.second_side();
    let mut b = x;
    for (k, &(xor, i, fi, j, fj)) in ops.iter().enumerate() {
        let (p, q) = (b[i].flip(fi), b[j].flip(fj ^ wrong.contains(&k)));
        let l = rewritten(&mut c, &mut r, xor, p, q);
        b.push(l);
    }
    let goals = a
        .iter()
        .zip(&b)
        .rev()
        .take(outs)
        .map(|(&p, &q)| Goal::Equal(p, q))
        .collect();
    (c, goals)
}

/// The value of every node under every assignment of at most 12 leaves (assignment `k` gives leaf
/// `i` the value of bit `i` of `k`), one bit each.
pub(crate) fn all_values(c: &Cone) -> Vec<Vec<bool>> {
    let rows = 1usize << c.leaves();
    let mut v: Vec<Vec<bool>> = Vec::with_capacity(c.len());
    for n in 0..u32::try_from(c.len()).unwrap() {
        let row = if let Some(i) = c.leaf_of(n) {
            (0..rows).map(|k| k >> i & 1 == 1).collect()
        } else if c.is_gate(n) {
            let [a, b] = c.fanins(n);
            (0..rows)
                .map(|k| {
                    let (x, y) = (value(&v, a, k), value(&v, b, k));
                    if c.is_xor(n) { x ^ y } else { x & y }
                })
                .collect()
        } else {
            vec![false; rows]
        };
        v.push(row);
    }
    v
}

/// The value of `l` under assignment `k`.
pub(crate) fn value(v: &[Vec<bool>], l: Lit, k: usize) -> bool {
    v[l.node() as usize][k] ^ l.is_compl()
}

/// The first assignment under which goal `g` fails.
pub(crate) fn fails(v: &[Vec<bool>], g: Goal) -> Option<usize> {
    (0..v[0].len()).find(|&k| match g {
        Goal::Equal(a, b) => value(v, a, k) != value(v, b, k),
        Goal::BothZero(a, b) => value(v, a, k) || value(v, b, k),
    })
}
