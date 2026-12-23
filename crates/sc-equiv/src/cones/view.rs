//! The one reading of the graph of a step: what each variable stands for.
//!
//! The simulation, the points and the unrolling of the reset phase all read the graph of
//! [`Step`] through [`run`]: a gate is a gate, and every other variable is what the caller says. An
//! undefined bit of gold is an input like any other, so what is proved holds for every value of it.

use sc_equiv_aig::aig::Node;
use sc_equiv_aig::{Aig, Lit};
use sc_equiv_model::step::Step;

/// Values with the operations of a gate: literals of a graph, or words of patterns.
pub(super) trait Logic {
    type V: Clone;
    fn constant(&mut self, one: bool) -> Self::V;
    fn not(&self, v: &Self::V) -> Self::V;
    fn and(&mut self, a: &Self::V, b: &Self::V) -> Self::V;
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
    let zero = g.constant(false);
    let mut vals = vec![zero; live.len()];
    for v in 1..live.len() {
        if !live[v] {
            continue;
        }
        let var = u32::try_from(v).unwrap_or(u32::MAX);
        let x = if let Some(Node::And(a, b)) = step.aig.node(var) {
            let (a, b) = (get(g, &vals, a), get(g, &vals, b));
            g.and(&a, &b)
        } else {
            leaf(g, var, &vals)
        };
        vals[v] = x;
    }
    vals
}
