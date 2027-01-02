//! The proof steps: a checker that shares no code with the engine repeats them, and every proved
//! goal must follow.
#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    reason = "tests unwrap, and a, b, x, y name literals"
)]

use std::collections::{BTreeMap, BTreeSet};

use craft_prove::{
    Cone, Cut, Goal, Linear, Lit, Outcome, Output, Parity, Proof, Rule, Step, Verdict, WordProof,
};

use crate::gen_cones::{all_values, fails, value};

/// The classes of the literals that the steps so far make equal: the parent of each node, with a
/// complement, ends at the lowest node of the class.
struct Union(Vec<Lit>);

impl Union {
    fn new(cone: &Cone) -> Union {
        let end = u32::try_from(cone.len()).unwrap();
        let own = (0..end).map(|n| Lit::new(n, false)).collect();
        Union(own)
    }

    fn find(&self, l: Lit) -> Lit {
        let mut l = l;
        loop {
            let p = self.0[l.node() as usize];
            if p.node() == l.node() {
                return l;
            }
            l = p.flip(l.is_compl());
        }
    }

    fn join(&mut self, a: Lit, b: Lit) {
        let (a, b) = (self.find(a), self.find(b));
        let (hi, lo) = if a.node() > b.node() { (a, b) } else { (b, a) };
        if hi.node() == lo.node() {
            assert_eq!(hi, lo, "a node is made equal to its complement");
        } else {
            self.0[hi.node() as usize] = lo.flip(hi.is_compl());
        }
    }
}

/// The kind and fanins of gate `n` over the classes: sorted, and the complements of an XOR moved
/// to the second entry of the pair.
fn shape(c: &Cone, u: &Union, n: u32) -> ((bool, Lit, Lit), bool) {
    let [a, b] = c.fanins(n).map(|f| u.find(f));
    let (a, b) = if a <= b { (a, b) } else { (b, a) };
    if c.is_xor(n) {
        let (p, q) = (
            a.positive().min(b.positive()),
            a.positive().max(b.positive()),
        );
        ((true, p, q), a.is_compl() ^ b.is_compl())
    } else {
        ((false, a, b), false)
    }
}

/// The literal that a shape is by the rules of a constant or an equal operand.
fn simple((xor, a, b): (bool, Lit, Lit)) -> Option<Lit> {
    if xor {
        return if a == b {
            Some(Lit::FALSE)
        } else {
            (a == Lit::FALSE).then_some(b)
        };
    }
    if a == Lit::FALSE || a == !b {
        Some(Lit::FALSE)
    } else if a == Lit::TRUE || a == b {
        Some(b)
    } else {
        None
    }
}

/// Whether the structure makes gate `a` equal to `b`: a one-level identity gives `b`, or the gate
/// `by` of the class of `b` has the same kind and fanins. The second can hold alone for a gate that an
/// identity simplifies: a proved goal is a step but no replacement in the engine, so the engine can
/// hash two gates before it reads their fanins as one literal.
fn hashes(c: &Cone, u: &Union, a: Lit, b: Lit, by: u32) -> bool {
    let (key, flip) = shape(c, u, a.node());
    let want = u.find(b).flip(a.is_compl() ^ flip);
    if by == 0 {
        return simple(key).is_some_and(|l| u.find(l) == want);
    }
    let (k, f) = shape(c, u, by);
    k == key && u.find(Lit::new(by, false)).flip(f) == want
}

/// Whether `l` is a function of the points `cut`, by its values under all assignments.
fn depends_on(v: &[Vec<bool>], l: Lit, cut: &Cut) -> bool {
    let mut of: BTreeMap<Vec<bool>, bool> = BTreeMap::new();
    (0..v[0].len()).all(|k| {
        let at: Vec<bool> = cut.points.iter().map(|&n| v[n as usize][k]).collect();
        let x = value(v, l, k);
        *of.entry(at).or_insert(x) == x
    })
}

/// A sum over GF(2) of products of two literals of the classes, by how often each occurs; a node is
/// its product with 1.
#[derive(Default)]
struct Sum(BTreeMap<(Lit, Lit), bool>);

impl Sum {
    /// Adds the product of `a` and `b`, which may be any two literals.
    fn add(&mut self, u: &Union, a: Lit, b: Lit) {
        let (a, b) = (u.find(a), u.find(b));
        let (a, b) = if a <= b { (a, b) } else { (b, a) };
        let one = |l: Lit| (Lit::TRUE, l);
        let key = match simple((false, a, b)) {
            Some(l) if l.is_compl() && l != Lit::TRUE => {
                self.flip(one(Lit::TRUE));
                one(!l)
            }
            Some(l) => one(l),
            None => (a, b),
        };
        if key != one(Lit::FALSE) {
            self.flip(key);
        }
    }

    fn flip(&mut self, key: (Lit, Lit)) {
        let e = self.0.entry(key).or_default();
        *e = !*e;
    }

    fn is_zero(&self) -> bool {
        self.0.values().all(|odd| !odd)
    }
}

/// The two ways to order a pair.
fn orders([a, b]: [Lit; 2]) -> [[Lit; 2]; 2] {
    [[a, b], [b, a]]
}

/// `s`, `p` and `q` in every way in which gate `g` is `!(s & p) & !(!s & q)`, with `s & p` at `on`
/// and `!s & q` at `off`.
fn selects(c: &Cone, u: &Union, g: u32, on: u32, off: u32) -> Vec<[Lit; 3]> {
    let and = |n: u32| {
        assert!(c.is_gate(n) && !c.is_xor(n), "{n} is no AND gate");
        c.fanins(n).map(|f| u.find(f))
    };
    let mut inner = and(g);
    let mut want = [on, off].map(|n| !u.find(Lit::new(n, false)));
    inner.sort_unstable();
    want.sort_unstable();
    assert_eq!(inner, want, "the operands of {g}");
    let mut out = Vec::new();
    for [s, p] in orders(and(on)) {
        for [t, q] in orders(and(off)) {
            if s == !t {
                out.push([s, p, q]);
            }
        }
    }
    out
}

/// Adds the equation `e` to `sum`, after a check of the gates it names.
fn add_equation(c: &Cone, u: &Union, e: Linear, sum: &mut Sum) {
    let lit = |n: u32| Lit::new(n, false);
    let mut add = |l: Lit| sum.add(u, l, Lit::TRUE);
    match e {
        Linear::Xor(g) => {
            assert!(c.is_xor(g));
            add(lit(g));
            for f in c.fanins(g) {
                add(f);
            }
        }
        Linear::And(g) => {
            assert!(c.is_gate(g) && !c.is_xor(g));
            add(lit(g));
            let [a, b] = c.fanins(g);
            sum.add(u, a, b);
        }
        Linear::XorOfAnds { g, on, off } => {
            let all = selects(c, u, g, on, off);
            let [s, _, q] = all.iter().find(|[_, p, q]| *p == !*q).unwrap();
            for l in [lit(g), Lit::TRUE, *q, *s] {
                add(l);
            }
        }
        Linear::Mux { g, on, off, data } => {
            assert!(c.is_xor(data));
            let all = selects(c, u, g, on, off);
            // `r = p ^ q` is the other operand of `data`, with the complements collected.
            let found = all.iter().find_map(|&[s, p, q]| {
                let d = u.find(lit(data));
                if p.node() != d.node() {
                    return None;
                }
                let flip = p.is_compl() ^ d.is_compl() ^ q.is_compl();
                orders(c.fanins(data).map(|f| u.find(f)))
                    .iter()
                    .find(|[a, _]| a.node() == q.node())
                    .map(|&[a, b]| [s, q, b.flip(flip ^ a.is_compl())])
            });
            let [s, q, r] = found.unwrap();
            for l in [lit(g), Lit::TRUE, q] {
                add(l);
            }
            sum.add(u, s, r);
        }
    }
}

/// Checks that `by` proves `a` equal to `b`; `v` holds the values under all assignments, which
/// decide the claim that the solver answered.
fn parity(c: &Cone, u: &Union, v: &[Vec<bool>], (a, b): (Lit, Lit), by: &Parity) {
    let mut sum = Sum::default();
    for l in [a, b] {
        sum.add(u, l, Lit::TRUE);
    }
    for &e in &by.gates {
        add_equation(c, u, e, &mut sum);
    }
    for &[x, y] in &by.rest {
        sum.add(u, x, y);
    }
    assert!(sum.is_zero(), "{a:?} {b:?}: a rest that is not listed");
    for k in 0..v[0].len() {
        let ones = by.rest.iter().filter(|t| t.iter().all(|&l| value(v, l, k)));
        assert_eq!(ones.count() % 2, 0, "{a:?} {b:?}: the rest is 1");
    }
}

/// A polynomial over the nodes of the classes, modulo `2^w`: the coefficient of each product of
/// nodes. A bit times itself is the bit, so a product is a set.
struct Poly {
    w: u32,
    terms: BTreeMap<BTreeSet<u32>, u128>,
}

impl Poly {
    fn new(w: u32) -> Poly {
        Poly {
            w,
            terms: BTreeMap::new(),
        }
    }

    /// Adds `c` times the product of the literals `of`.
    fn add(&mut self, of: &[Lit], c: u128) {
        let Some((l, rest)) = of
            .iter()
            .enumerate()
            .find(|(_, l)| l.is_compl())
            .map(|(i, l)| {
                let mut rest = of.to_vec();
                rest.remove(i);
                (*l, rest)
            })
        else {
            let product: BTreeSet<u32> = of.iter().map(|l| l.node()).collect();
            if !product.contains(&0) {
                let e = self.terms.entry(product).or_default();
                *e = e.wrapping_add(c) & ((1 << self.w) - 1);
            }
            return;
        };
        // `(1 - x) y` is `y - x y`.
        self.add(&rest, c);
        let with: Vec<Lit> = rest.into_iter().chain([!l]).collect();
        self.add(&with, c.wrapping_neg());
    }

    fn majority(&mut self, [x, y, z]: [Lit; 3], c: u128) {
        for t in [[x, y], [x, z], [y, z]] {
            self.add(&t, c);
        }
        self.add(&[x, y, z], c.wrapping_mul(2).wrapping_neg());
    }

    /// Whether the polynomial is 0 for all values of the leaves: every gate is replaced by what it
    /// reads, the last one first.
    fn vanishes(mut self, c: &Cone, u: &Union) -> bool {
        loop {
            self.terms.retain(|_, c| *c != 0);
            let gates = self
                .terms
                .keys()
                .flatten()
                .copied()
                .filter(|&n| c.is_gate(n));
            let Some(n) = gates.max() else {
                return self.terms.is_empty();
            };
            let [a, b] = c.fanins(n).map(|f| u.find(f));
            let with: Vec<_> = self
                .terms
                .keys()
                .filter(|k| k.contains(&n))
                .cloned()
                .collect();
            for mut k in with {
                let d = self.terms.remove(&k).unwrap();
                k.remove(&n);
                let rest: Vec<Lit> = k.into_iter().map(|m| Lit::new(m, false)).collect();
                let both = [&rest[..], &[a, b]].concat();
                if c.is_xor(n) {
                    self.add(&[&rest[..], &[a]].concat(), d);
                    self.add(&[&rest[..], &[b]].concat(), d);
                    self.add(&both, d.wrapping_mul(2).wrapping_neg());
                } else {
                    self.add(&both, d);
                }
            }
        }
    }
}

/// Checks that the two words of `by` are equal: every adder in it is one, and the listed multiples
/// of their equations are the difference of the two words.
fn word(c: &Cone, proof: &Proof, v: &[Vec<bool>], by: &WordProof) {
    let mut u = Union::new(c);
    for s in &proof.steps[..by.after as usize] {
        u.join(s.a, s.b);
    }
    let w = u32::try_from(by.bits.len()).unwrap();
    assert!((1..128).contains(&w), "the checker counts with 128 bits");
    let mut p = Poly::new(w);
    for (i, bits) in by.bits.iter().enumerate() {
        let [a, b] = bits.map(|l| u.find(l));
        p.add(&[a], 1 << i);
        p.add(&[b], (1u128 << i).wrapping_neg());
    }
    for a in &by.adders {
        let [gate, out] = [Lit::new(a.gate, false), a.out].map(|l| u.find(l).node());
        assert_eq!(gate, out, "{a:?} is shown by another gate");
        for k in 0..v[0].len() {
            let ones = a.of.iter().filter(|&&l| value(v, l, k)).count();
            let want = match a.output {
                Output::Sum => ones % 2 == 1,
                Output::Carry => ones >= 2,
            };
            assert_eq!(value(v, a.out, k), want, "{a:?} is no adder");
        }
        let words = a.times.words();
        let times = u128::from(words[0]) | u128::from(words[1]) << 64;
        let of = a.of.map(|l| u.find(l));
        p.add(&[u.find(a.out)], times.wrapping_neg());
        match a.output {
            Output::Sum => {
                for l in of {
                    p.add(&[l], times);
                }
                p.majority(of, times.wrapping_mul(2).wrapping_neg());
            }
            Output::Carry => p.majority(of, times),
        }
    }
    assert!(p.vanishes(c, &u), "the equations are not the difference");
}

/// Repeats the steps of `out` over `cone` and checks every verdict against all assignments. Where
/// the checker of a real proof repeats a table or a solver call by its own means, all assignments
/// decide here.
pub(crate) fn check(cone: &Cone, goals: &[Goal], out: &Outcome) {
    check_on(cone, goals, out, &all_values(cone));
}

/// [`check`] with the values `v` of each node under some assignments, for a cone with too many leaves for
/// all of them: a wrong step can get through, but the sums of the words are exact.
pub(crate) fn check_on(cone: &Cone, goals: &[Goal], out: &Outcome, v: &[Vec<bool>]) {
    // The gates that the proof adds are gates like any other: their values follow from their operands.
    let cone = &cone.with_gates(&out.proof.gates).unwrap();
    let mut v = v.to_vec();
    for &[a, b] in &out.proof.gates {
        let row = (0..v[0].len()).map(|k| value(&v, a, k) && value(&v, b, k));
        let row = row.collect();
        v.push(row);
    }
    let v = &v;
    let mut u = Union::new(cone);
    let mut words = BTreeSet::new();
    let mut due: BTreeMap<usize, Vec<Goal>> = BTreeMap::new();
    for (g, d) in goals.iter().zip(&out.verdicts) {
        let truth = fails(v, *g);
        match d {
            Verdict::Proved { steps } => {
                assert_eq!(truth, None, "{g:?} is proved and fails");
                due.entry(*steps as usize).or_default().push(*g);
            }
            Verdict::Refuted(leaves) => {
                let mut shown: Vec<Vec<bool>> = Vec::with_capacity(cone.len());
                for n in 0..u32::try_from(cone.len()).unwrap() {
                    let of = cone.leaf_of(n).map(|i| leaves.get(i as usize));
                    let x = of.unwrap_or_else(|| {
                        let [a, b] = cone.fanins(n).map(|l| (n > 0).then(|| value(&shown, l, 0)));
                        let (a, b) = (a.unwrap_or(false), b.unwrap_or(false));
                        if cone.is_xor(n) { a ^ b } else { a & b }
                    });
                    shown.push(vec![x]);
                }
                assert!(fails(&shown, *g).is_some(), "{g:?} holds under {leaves:?}");
            }
            Verdict::Open(_) => {}
        }
    }
    for at in 0..=out.proof.steps.len() {
        for g in due.remove(&at).unwrap_or_default() {
            let holds = match g {
                Goal::Equal(a, b) => u.find(a) == u.find(b),
                Goal::BothZero(a, b) => [a, b].iter().all(|&l| u.find(l) == Lit::FALSE),
            };
            assert!(holds, "{g:?} does not follow from the first {at} steps");
        }
        let Some(&Step { a, b, by }) = out.proof.steps.get(at) else {
            break;
        };
        match by {
            Rule::Hash(g) => {
                assert!(hashes(cone, &u, a, b, g), "step {at}: {a:?} is not {b:?}");
            }
            Rule::Parity(k) => {
                parity(cone, &u, v, (a, b), &out.proof.parities[k as usize]);
            }
            Rule::Word(k) => {
                let by = &out.proof.words[k as usize];
                assert!(by.after as usize <= at, "step {at} rests on a later step");
                assert!(by.bits.contains(&[a, b]), "step {at} is no bit of its word");
                if words.insert(k) {
                    word(cone, &out.proof, v, by);
                }
            }
            Rule::Table(k) => {
                assert_eq!(fails(v, Goal::Equal(a, b)), None, "step {at}: {a:?} {b:?}");
                let cut = &out.proof.cuts[k as usize];
                assert!(u.find(a) == u.find(b) || depends_on(v, a, cut), "step {at}");
            }
            Rule::Sat => {
                assert_eq!(fails(v, Goal::Equal(a, b)), None, "step {at}: {a:?} {b:?}");
            }
        }
        u.join(a, b);
    }
    assert!(due.is_empty(), "a goal rests on steps that are not there");
}
