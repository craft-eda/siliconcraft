//! The questions for the solver: many claims of one list in one CNF.
//!
//! The claims of a list rest on each other, so one CNF asks for the first of them that fails. With
//! `d_i` for "claim `i` fails" and `p_i` for "everything before claim `i` holds":
//!
//! ```text
//! p_i -> p_(i-1),  p_i -> what holds before claim i and after claim i-1
//! d_i -> p_i,      d_i -> claim i fails
//! d_1 | d_2 | ...
//! ```
//!
//! Suppose some claims fail for some values of the leaves, and take such values and the first claim
//! `i` that fails for them. Everything before it holds for them. The clauses of the logic are true for
//! them, because they read classes only by the steps before the first claim. So the values with `d_i`
//! and the `p` up to `p_i` satisfy the CNF. When it is unsatisfiable, no claim fails, given what is
//! before the list.
//!
//! The logic of a node may be left out at any point: its variable is free then, which can only make
//! the CNF satisfiable. So an adder is asked with the logic down to its inputs first. A claim that fails
//! is taken out of the list and asked alone with all of its logic and all that is before it. The others
//! may use it: it is something that holds before them, like a step that needs no solver.

use rustc_hash::{FxHashMap, FxHashSet};

use super::file::{Adder, Word};
use super::logic::{Lit, node};
use super::proof::{Proof, Question};
use crate::solver::Cnf;

/// A CNF over the classes of a section by the steps before `t`.
struct Encoder<'a> {
    proof: &'a Proof<'a>,
    t: u32,
    cnf: Cnf,
    /// The variable of each class, by its first node.
    of: FxHashMap<u32, i32>,
    /// The gates whose clauses are there.
    done: FxHashSet<u32>,
}

/// A question: the CNF, and the literals "claim `i` fails and everything before it holds" for the
/// claims in it, by position.
pub(super) struct Asked {
    pub(super) cnf: Cnf,
    pub(super) fails: Vec<(usize, i32)>,
}

/// The gate that a walk goes on with.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Below {
    /// The first node of the class.
    First,
    /// The node as the graph has it.
    Same,
}

impl<'a> Encoder<'a> {
    fn new(proof: &'a Proof<'a>, t: u32) -> Encoder<'a> {
        Encoder {
            proof,
            t,
            cnf: Cnf::default(),
            of: FxHashMap::default(),
            done: FxHashSet::default(),
        }
    }

    fn fresh(&mut self) -> i32 {
        self.cnf.vars += 1;
        i32::try_from(self.cnf.vars).unwrap_or(i32::MAX)
    }

    /// The variable of literal `l`.
    fn lit(&mut self, l: Lit) -> i32 {
        let l = self.proof.find(l, self.t);
        let x = if let Some(x) = self.of.get(&node(l)) {
            *x
        } else {
            let x = self.fresh();
            self.of.insert(node(l), x);
            if node(l) == 0 {
                self.cnf.clause(&[-x]);
            }
            x
        };
        if l & 1 == 1 { -x } else { x }
    }

    /// The variable of literal `l`, if its class has one.
    fn known(&self, l: Lit) -> Option<i32> {
        let l = self.proof.find(l, self.t);
        let x = *self.of.get(&node(l))?;
        Some(if l & 1 == 1 { -x } else { x })
    }

    /// `o = a & b`.
    fn and(&mut self, o: i32, a: i32, b: i32) {
        self.cnf.clause(&[-o, a]);
        self.cnf.clause(&[-o, b]);
        self.cnf.clause(&[o, -a, -b]);
    }

    /// `o = a ^ b`.
    fn xor(&mut self, o: i32, a: i32, b: i32) {
        self.cnf.clause(&[-o, a, b]);
        self.cnf.clause(&[-o, -a, -b]);
        self.cnf.clause(&[o, -a, b]);
        self.cnf.clause(&[o, a, -b]);
    }

    /// The clauses of gate `n`.
    fn gate(&mut self, n: u32, xor: bool, of: [Lit; 2]) {
        let o = self.lit(n << 1);
        let [a, b] = of.map(|l| self.lit(l));
        if xor {
            self.xor(o, a, b);
        } else {
            self.and(o, a, b);
        }
    }

    /// Adds the logic of the gate `n` and of what it reads, down to the classes `stops`.
    fn load(&mut self, n: u32, below: Below, stops: &FxHashSet<u32>) {
        let mut stack = vec![n];
        while let Some(n) = stack.pop() {
            let Some((xor, of)) = self.proof.logic.gate(n) else {
                continue;
            };
            if !self.done.insert(n) {
                continue;
            }
            self.gate(n, xor, of);
            for l in of {
                let first = node(self.proof.find(l, self.t));
                if !stops.contains(&first) {
                    stack.push(if below == Below::First {
                        first
                    } else {
                        node(l)
                    });
                }
            }
        }
    }
}

/// The chain of the claims.
#[derive(Default)]
struct Chain {
    /// `p_i`, none while nothing is before.
    before: Option<i32>,
    fails: Vec<(usize, i32)>,
}

impl Chain {
    /// Everything before the next claim holds, and so do the pairs `equal`.
    fn holds(&mut self, e: &mut Encoder<'_>, equal: &[(i32, i32)]) {
        if equal.is_empty() {
            return;
        }
        let p = e.fresh();
        if let Some(q) = self.before {
            e.cnf.clause(&[-p, q]);
        }
        for (x, y) in equal {
            e.cnf.clause(&[-p, -x, *y]);
            e.cnf.clause(&[-p, *x, -y]);
        }
        self.before = Some(p);
    }

    /// The literal "claim `i` fails and everything before it holds".
    fn claim(&mut self, e: &mut Encoder<'_>, i: usize) -> i32 {
        let d = e.fresh();
        if let Some(p) = self.before {
            e.cnf.clause(&[-d, p]);
        }
        self.fails.push((i, d));
        d
    }

    fn end(self, mut e: Encoder<'_>) -> Asked {
        let some: Vec<i32> = self.fails.iter().map(|f| f.1).collect();
        e.cnf.clause(&some);
        Asked {
            cnf: e.cnf,
            fails: self.fails,
        }
    }
}

/// The question whether one of the steps `asks` (ascending) fails, given the steps before the
/// first. The claims in `apart` are proved elsewhere from what is before them, and only hold here.
pub(super) fn steps(proof: &Proof<'_>, asks: &[(u32, Question)], apart: &[usize]) -> Asked {
    let t = asks.first().map_or(0, |a| a.0);
    let mut e = Encoder::new(proof, t);
    let none = FxHashSet::default();
    // The logic first, so that the steps between two claims are known to be about it.
    for (i, (k, q)) in asks.iter().enumerate() {
        if apart.contains(&i) {
            continue;
        }
        let s = proof.section.steps[*k as usize];
        let of: Vec<Lit> = match q {
            Question::Equal => vec![s.a, s.b],
            Question::Rest(p) => proof.section.parities[*p as usize].rest.concat(),
        };
        for l in of {
            e.lit(l);
            e.load(node(proof.find(l, t)), Below::First, &none);
        }
    }
    let mut chain = Chain::default();
    let mut from = t;
    for (i, (k, q)) in asks.iter().enumerate() {
        if apart.contains(&i) {
            continue;
        }
        let mut equal = Vec::new();
        for s in &proof.section.steps[from as usize..*k as usize] {
            if let (Some(x), Some(y)) = (e.known(s.a), e.known(s.b))
                && x != y
            {
                equal.push((x, y));
            }
        }
        from = *k;
        chain.holds(&mut e, &equal);
        let d = chain.claim(&mut e, i);
        let s = proof.section.steps[*k as usize];
        match q {
            Question::Equal => {
                let (x, y) = (e.lit(s.a), e.lit(s.b));
                e.cnf.clause(&[-d, x, y]);
                e.cnf.clause(&[-d, -x, -y]);
            }
            Question::Rest(p) => {
                let mut sum = None;
                for [a, b] in &proof.section.parities[*p as usize].rest {
                    let (a, b) = (e.lit(*a), e.lit(*b));
                    let o = e.fresh();
                    e.and(o, a, b);
                    sum = Some(match sum {
                        None => o,
                        Some(s) => {
                            let x = e.fresh();
                            e.xor(x, s, o);
                            x
                        }
                    });
                }
                match sum {
                    Some(s) => e.cnf.clause(&[-d, s]),
                    None => e.cnf.clause(&[-d]),
                }
            }
        }
    }
    chain.end(e)
}

/// `x ^ y ^ z` or the majority of an adder, as a new variable.
fn output(e: &mut Encoder<'_>, a: &Adder) -> i32 {
    let [x, y, z] = a.of.map(|l| e.lit(l));
    let o = e.fresh();
    if a.carry {
        for (p, q) in [(x, y), (x, z), (y, z)] {
            e.cnf.clause(&[o, -p, -q]);
            e.cnf.clause(&[-o, p, q]);
        }
    } else {
        let p = e.fresh();
        e.xor(p, x, y);
        e.xor(o, p, z);
    }
    o
}

/// The question whether one of the adders `part` of the word `w` is none, given the steps that the
/// word reads and its adders before the first of them. The logic ends at the inputs of the adders of the
/// word, or with `all` at the leaves. `apart` as for [`steps`], from the first of `part`.
pub(super) fn adders(
    proof: &Proof<'_>,
    w: &Word,
    part: (usize, usize),
    apart: &[usize],
    all: bool,
) -> Asked {
    let mut e = Encoder::new(proof, w.after);
    let none = FxHashSet::default();
    let mut stops = FxHashSet::default();
    if !all {
        let of = w.adders.iter().flat_map(|a| a.of);
        stops.extend(of.map(|l| node(proof.find(l, w.after))));
    }
    let here = &w.adders[part.0..part.1];
    for (i, a) in here.iter().enumerate() {
        if apart.contains(&i) {
            continue;
        }
        if all {
            for l in a.of.into_iter().chain([a.gate << 1]) {
                e.load(node(proof.find(l, w.after)), Below::First, &none);
            }
            e.load(a.gate, Below::First, &none);
        } else {
            e.load(a.gate, Below::Same, &stops);
        }
    }
    // The carries before that the logic reads: a later one can bring in the inputs of others.
    for a in w.adders[..part.0].iter().rev().filter(|a| a.carry) {
        if let Some(x) = e.known(a.out) {
            let y = output(&mut e, a);
            e.cnf.clause(&[-x, y]);
            e.cnf.clause(&[x, -y]);
        }
    }
    let mut chain = Chain::default();
    for (i, a) in here.iter().enumerate() {
        let is_apart = apart.contains(&i);
        if is_apart && e.known(a.out).is_none() {
            continue;
        }
        let (x, y) = (e.lit(a.out), output(&mut e, a));
        if !is_apart {
            let d = chain.claim(&mut e, i);
            e.cnf.clause(&[-d, x, y]);
            e.cnf.clause(&[-d, -x, -y]);
        }
        chain.holds(&mut e, &[(x, y)]);
    }
    chain.end(e)
}
