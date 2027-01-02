//! The one reading of the graph of a step: what each variable stands for.
//!
//! The simulation, the points and the unrolling of the reset phase all read the graph of
//! [`Step`] through [`run`]: a gate is a gate, and every other variable is what the caller says. An
//! undefined bit of gold is an input like any other, so what is proved holds for every value of it.

use craft_model::step::Step;
use craft_model_aig::aig::Node;
use craft_model_aig::{Aig, Lit};

/// Values with the operations of a gate: literals of a graph, or words of patterns.
pub(super) trait Logic {
    type V: Clone;
    fn constant(&mut self, one: bool) -> Self::V;
    fn not(&self, v: &Self::V) -> Self::V;
    fn and(&mut self, a: &Self::V, b: &Self::V) -> Self::V;
    /// The value of a gate, from the values of its operands and whether each is negated.
    fn gate(&mut self, (a, not_a): (&Self::V, bool), (b, not_b): (&Self::V, bool)) -> Self::V {
        match (not_a, not_b) {
            (false, false) => self.and(a, b),
            (true, false) => self.and(&self.not(a), b),
            (false, true) => self.and(a, &self.not(b)),
            (true, true) => self.and(&self.not(a), &self.not(b)),
        }
    }
    /// The value of an undefined bit of gold.
    fn undefined(&mut self) -> Self::V {
        self.constant(false)
    }
    /// The next value of a gold register bit: `gold`, or `imp`, the value of the netlist, where it is
    /// undefined.
    fn where_undefined(&mut self, undefined: &Self::V, imp: &Self::V, gold: &Self::V) -> Self::V {
        self.mux(undefined, imp, gold)
    }
    /// What reads the level of a clock gets in a step in which it changes when `changes` is 1. A reader can have the
    /// one before and the one after.
    fn raced(&mut self, level: &Self::V, _changes: &Self::V) -> Self::V {
        level.clone()
    }
    /// `s ? t : e`.
    fn mux(&mut self, s: &Self::V, t: &Self::V, e: &Self::V) -> Self::V {
        let n = self.not(s);
        let (a, b) = (self.and(s, t), self.and(&n, e));
        let (a, b) = (self.not(&a), self.not(&b));
        let none = self.and(&a, &b);
        self.not(&none)
    }
}

/// One word of 64 patterns.
pub(super) struct Word;

impl Logic for Word {
    type V = u64;
    fn constant(&mut self, one: bool) -> u64 {
        if one { u64::MAX } else { 0 }
    }
    fn not(&self, v: &u64) -> u64 {
        !v
    }
    fn and(&mut self, a: &u64, b: &u64) -> u64 {
        a & b
    }
}

/// Some words of 64 patterns at once: a gate that is not in the cache costs as much as for one.
pub(super) struct Words;

/// The words of [`Words`].
pub(super) const WIDE: usize = 4;

impl Logic for Words {
    type V = [u64; WIDE];
    fn constant(&mut self, one: bool) -> [u64; WIDE] {
        [if one { u64::MAX } else { 0 }; WIDE]
    }
    fn not(&self, v: &[u64; WIDE]) -> [u64; WIDE] {
        v.map(|x| !x)
    }
    fn and(&mut self, a: &[u64; WIDE], b: &[u64; WIDE]) -> [u64; WIDE] {
        self.gate((a, false), (b, false))
    }
    // No branch: the negations of a graph follow no rule.
    #[inline]
    fn gate(
        &mut self,
        (a, not_a): (&[u64; WIDE], bool),
        (b, not_b): (&[u64; WIDE], bool),
    ) -> [u64; WIDE] {
        let mask = |not: bool| u64::from(not).wrapping_neg();
        let (p, q) = (mask(not_a), mask(not_b));
        let mut out = [0; WIDE];
        for (x, (a, b)) in out.iter_mut().zip(a.iter().zip(b)) {
            *x = (a ^ p) & (b ^ q);
        }
        out
    }
}

/// Values of 64 runs that are 0, 1 or unknown: the runs in which it is 1, and those in which it is 0.
pub(super) struct Known;

impl Logic for Known {
    type V = (u64, u64);
    fn constant(&mut self, one: bool) -> (u64, u64) {
        if one { (u64::MAX, 0) } else { (0, u64::MAX) }
    }
    fn not(&self, v: &(u64, u64)) -> (u64, u64) {
        (v.1, v.0)
    }
    fn and(&mut self, a: &(u64, u64), b: &(u64, u64)) -> (u64, u64) {
        (a.0 & b.0, a.1 | b.1)
    }
    fn undefined(&mut self) -> (u64, u64) {
        (0, 0)
    }
    fn raced(&mut self, level: &(u64, u64), changes: &(u64, u64)) -> (u64, u64) {
        (level.0 & changes.1, level.1 & changes.1)
    }
    fn where_undefined(&mut self, u: &(u64, u64), _: &(u64, u64), gold: &(u64, u64)) -> (u64, u64) {
        (gold.0 & u.1, gold.1 & u.1)
    }
}

/// Whether a signal reads a variable of a set.
pub(super) struct Any;

impl Logic for Any {
    type V = bool;
    fn constant(&mut self, _: bool) -> bool {
        false
    }
    fn not(&self, v: &bool) -> bool {
        *v
    }
    fn and(&mut self, a: &bool, b: &bool) -> bool {
        *a || *b
    }
}

/// The value of literal `l`.
pub(super) fn get<L: Logic>(g: &L, vals: &[L::V], l: Lit) -> L::V {
    let v = &vals[l.var() as usize];
    if l.is_negated() { g.not(v) } else { v.clone() }
}

/// The next value of the register bit of variable `v`; `None` for any other variable.
pub(super) fn next_of(aig: &Aig, v: u32) -> Option<Lit> {
    match aig.node(v) {
        Some(Node::Latch(id)) => aig.latch(id).map(|l| l.next),
        _ => None,
    }
}

/// The variables that `roots` read inside the step, through the gates. A register or an input is an
/// end.
pub(super) fn reached(step: &Step, roots: impl Iterator<Item = Lit>) -> Vec<bool> {
    let mut seen = vec![false; step.aig.num_vars() as usize + 1];
    let mut stack: Vec<u32> = roots.map(Lit::var).collect();
    while let Some(v) = stack.pop() {
        if std::mem::replace(&mut seen[v as usize], true) {
            continue;
        }
        if let Some(Node::And(a, b)) = step.aig.node(v) {
            stack.extend([a.var(), b.var()]);
        }
    }
    seen
}

/// The values of the variables marked in `live`, by variable. `leaf` gives the value of a
/// register or an input; a variable that is not live has the value 0.
pub(super) fn run<L: Logic>(
    step: &Step,
    live: &[bool],
    g: &mut L,
    leaf: &mut dyn FnMut(&mut L, u32) -> L::V,
) -> Vec<L::V> {
    run_with(step, live, g, &mut |g, v, _| leaf(g, v))
}

/// Gives the value of a variable that is no gate, from those of the variables before it.
type Leaf<'a, L> = &'a mut dyn FnMut(&mut L, u32, &[<L as Logic>::V]) -> <L as Logic>::V;

/// [`run`] where `leaf` can read the values of the variables before it.
pub(super) fn run_with<L: Logic>(
    step: &Step,
    live: &[bool],
    g: &mut L,
    leaf: Leaf<'_, L>,
) -> Vec<L::V> {
    let order = (0u32..).zip(live).skip(1).filter(|(_, l)| **l);
    run_in(step, live.len(), order.map(|(v, _)| v), g, leaf)
}

/// [`run_with`] for the variables of `order`, each after those that it reads. `len` is the number of
/// variables, with the constant.
pub(super) fn run_in<L: Logic>(
    step: &Step,
    len: usize,
    order: impl Iterator<Item = u32>,
    g: &mut L,
    leaf: Leaf<'_, L>,
) -> Vec<L::V> {
    let zero = g.constant(false);
    let mut vals = vec![zero; len];
    for var in order {
        let x = if let Some(Node::And(a, b)) = step.aig.node(var) {
            let (a, b) = (get(g, &vals, a), get(g, &vals, b));
            g.and(&a, &b)
        } else {
            leaf(g, var, &vals)
        };
        vals[var as usize] = x;
    }
    vals
}
