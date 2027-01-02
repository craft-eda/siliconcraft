//! The moves of the search.

use std::cmp::Reverse;
use std::collections::BinaryHeap;

use super::ops::{consistent, inverse};
use super::rng::Rng;
use crate::eval::apply;
use crate::term::{Arena, Op, TermId};
use crate::value::Bv;

/// The probability, in parts of 1000, of an inverse value where a consistent one may be chosen.
const PROB_INVERSE: u64 = 990;
/// The probability, in parts of 1000, of an essential operand where a random one may be chosen.
const PROB_ESSENTIAL: u64 = 990;

/// The limits of a search. A search stops when it reaches one of them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    /// The most propagation steps: one step is one operand that a target goes down to. A move
    /// that ends in a conflict counts at least one.
    pub props: u64,
    /// The most value updates: one update is a term that gets a value.
    pub updates: u64,
}

impl Limits {
    /// No limit.
    pub const NONE: Self = Self {
        props: u64::MAX,
        updates: u64::MAX,
    };
}

#[derive(Clone, Copy)]
struct Node {
    op: Op,
    width: u32,
    lo: u32,
    /// The operands, as indices of the nodes.
    kids: [u32; 3],
    arity: u8,
    /// True when no variable is below.
    fixed: bool,
}

const NOT_IN: u32 = u32::MAX;

struct Engine {
    nodes: Vec<Node>,
    val: Vec<Bv>,
    /// The nodes that use a node, in CSR form.
    parent_at: Vec<u32>,
    parents: Vec<u32>,
    is_root: Vec<bool>,
    /// The false roots, and the place of each root in it.
    unsat: Vec<u32>,
    unsat_at: Vec<u32>,
    /// The node of each variable of the arena, when it is in the cone.
    var_node: Vec<u32>,
    rng: Rng,
    props: u64,
    updates: u64,
    queued: Vec<bool>,
    heap: BinaryHeap<Reverse<u32>>,
}

fn is_core(op: Op) -> bool {
    (op as u8) <= (Op::Extract as u8)
}

impl Engine {
    fn new(a: &Arena, assertions: &[TermId], seed: u64) -> Option<Self> {
        let cone = a.cone(assertions);
        let mut dense = vec![NOT_IN; a.len()];
        for (i, t) in cone.iter().enumerate() {
            dense[t.0 as usize] = i as u32;
        }
        let mut nodes: Vec<Node> = Vec::with_capacity(cone.len());
        let mut var_node = vec![NOT_IN; a.vars().len()];
        for (i, &t) in cone.iter().enumerate() {
            let n = a.node(t);
            if !is_core(n.op) {
                return None;
            }
            let mut kids = [0; 3];
            let arity = n.op.arity();
            for (k, c) in n.children().enumerate() {
                kids[k] = dense[c.0 as usize];
            }
            let fixed = match n.op {
                Op::Const => true,
                Op::Var => {
                    var_node[n.args[0] as usize] = i as u32;
                    false
                }
                _ => kids[..arity].iter().all(|&k| nodes[k as usize].fixed),
            };
            nodes.push(Node {
                op: n.op,
                width: n.width,
                lo: if n.op == Op::Extract { n.args[1] } else { 0 },
                kids,
                arity: arity as u8,
                fixed,
            });
        }
        let mut count = vec![0u32; nodes.len() + 1];
        for n in &nodes {
            for &k in &n.kids[..n.arity as usize] {
                count[k as usize + 1] += 1;
            }
        }
        for i in 0..nodes.len() {
            count[i + 1] += count[i];
        }
        let parent_at = count.clone();
        let mut fill = count;
        let mut parents = vec![0; parent_at[nodes.len()] as usize];
        for (i, n) in nodes.iter().enumerate() {
            for &k in &n.kids[..n.arity as usize] {
                parents[fill[k as usize] as usize] = i as u32;
                fill[k as usize] += 1;
            }
        }
        let mut val: Vec<Bv> = Vec::with_capacity(nodes.len());
        for (i, &t) in cone.iter().enumerate() {
            let n = nodes[i];
            let v = match n.op {
                Op::Const => a.value(t)?,
                Op::Var => Bv::zero(n.width),
                op => {
                    let x: Vec<&Bv> = n.kids[..n.arity as usize]
                        .iter()
                        .map(|&k| &val[k as usize])
                        .collect();
                    apply(op, n.width, n.lo, &x)
                }
            };
            val.push(v);
        }
        let mut e = Self {
            is_root: vec![false; nodes.len()],
            unsat: Vec::new(),
            unsat_at: vec![NOT_IN; nodes.len()],
            queued: vec![false; nodes.len()],
            heap: BinaryHeap::new(),
            nodes,
            val,
            parent_at,
            parents,
            var_node,
            rng: Rng::new(seed),
            props: 0,
            updates: 0,
        };
        for &r in assertions {
            let r = dense[r.0 as usize] as usize;
            if !std::mem::replace(&mut e.is_root[r], true) {
                e.note_root(r as u32);
            }
        }
        Some(e)
    }

    /// Puts a root in the list of false roots or takes it out, by its value.
    fn note_root(&mut self, r: u32) {
        let at = self.unsat_at[r as usize];
        let holds = self.val[r as usize].is_one();
        if holds && at != NOT_IN {
            let last = *self.unsat.last().unwrap_or(&r);
            self.unsat.swap_remove(at as usize);
            self.unsat_at[last as usize] = at;
            self.unsat_at[r as usize] = NOT_IN;
        } else if !holds && at == NOT_IN {
            self.unsat_at[r as usize] = self.unsat.len() as u32;
            self.unsat.push(r);
        }
    }

    fn push_parents(&mut self, i: u32) {
        for k in self.parent_at[i as usize]..self.parent_at[i as usize + 1] {
            let p = self.parents[k as usize];
            if !std::mem::replace(&mut self.queued[p as usize], true) {
                self.heap.push(Reverse(p));
            }
        }
    }

    fn eval_node(&self, i: u32) -> Bv {
        let n = self.nodes[i as usize];
        let x: [&Bv; 3] =
            std::array::from_fn(|k| &self.val[n.kids[k.min(n.arity as usize - 1)] as usize]);
        apply(n.op, n.width, n.lo, &x[..n.arity as usize])
    }

    /// Gives a variable a value and evaluates the terms above it that change. Returns the
    /// number of updates.
    fn update_cone(&mut self, var: u32, v: Bv) -> u64 {
        if self.val[var as usize] == v {
            return 0;
        }
        self.val[var as usize] = v;
        let mut updates = 1;
        if self.is_root[var as usize] {
            self.note_root(var);
        }
        self.push_parents(var);
        while let Some(Reverse(i)) = self.heap.pop() {
            self.queued[i as usize] = false;
            let v = self.eval_node(i);
            updates += 1;
            if v != self.val[i as usize] {
                self.val[i as usize] = v;
                if self.is_root[i as usize] {
                    self.note_root(i);
                }
                self.push_parents(i);
            }
        }
        updates
    }

    fn operands(&self, i: u32) -> [&Bv; 3] {
        let n = &self.nodes[i as usize];
        std::array::from_fn(|k| &self.val[n.kids[k.min(n.arity as usize - 1)] as usize])
    }

    /// True when the operand at `pos` of node `i` can take a value that gives `t`. A fixed
    /// operand can only keep its value.
    fn invertible(&self, i: u32, pos: usize, t: &Bv, rng: &mut Rng) -> bool {
        let n = &self.nodes[i as usize];
        let x = self.operands(i);
        let x = &x[..n.arity as usize];
        if self.nodes[n.kids[pos] as usize].fixed {
            return apply(n.op, n.width, n.lo, x) == *t;
        }
        inverse(n.op, n.lo, pos, t, x, rng).is_some()
    }

    /// The operand that the target goes down to, and whether it is the only one that can change.
    fn select_path(&self, i: u32, t: &Bv, rng: &mut Rng) -> Option<(usize, bool)> {
        let n = self.nodes[i as usize];
        let cond = n.op == Op::Ite && self.val[n.kids[0] as usize].is_one();
        let mut cands = [0usize; 3];
        let mut count = 0;
        for k in 0..n.arity as usize {
            let disabled = n.op == Op::Ite && ((k == 1 && !cond) || (k == 2 && cond));
            if !self.nodes[n.kids[k] as usize].fixed && !disabled {
                cands[count] = k;
                count += 1;
            }
        }
        match count {
            0 => return None,
            1 => return Some((cands[0], true)),
            _ => {}
        }
        if rng.chance(PROB_ESSENTIAL) {
            let mut ess = [0usize; 3];
            let mut ne = 0;
            for &k in &cands[..count] {
                // An operand is essential when no other operand can give the target.
                let mut probe = *rng;
                let others = (0..n.arity as usize).filter(|&j| j != k);
                if !{ others }.any(|j| self.invertible(i, j, t, &mut probe)) {
                    ess[ne] = k;
                    ne += 1;
                }
            }
            if ne > 0 {
                return Some((ess[rng.below(ne as u64) as usize], false));
            }
        }
        Some((cands[rng.below(count as u64) as usize], false))
    }

    /// Takes a false root down to a variable. Returns the variable and its new value, and the
    /// number of steps.
    fn select_move(&mut self, root: u32) -> (Option<(u32, Bv)>, u64) {
        let mut rng = self.rng;
        let r = self.descend(root, &mut rng);
        self.rng = rng;
        r
    }

    fn descend(&self, root: u32, rng: &mut Rng) -> (Option<(u32, Bv)>, u64) {
        let (mut cur, mut t, mut steps) = (root, Bv::bit1(true), 0);
        loop {
            let n = self.nodes[cur as usize];
            if n.fixed {
                return (None, steps);
            }
            if n.arity == 0 {
                return (Some((cur, t)), steps);
            }
            let Some((pos, only)) = self.select_path(cur, &t, rng) else {
                return (None, steps);
            };
            let x = self.operands(cur);
            let x = &x[..n.arity as usize];
            let inv = if only || rng.chance(PROB_INVERSE) {
                inverse(n.op, n.lo, pos, &t, x, rng)
            } else {
                None
            };
            t = inv.unwrap_or_else(|| consistent(n.op, n.lo, pos, &t, x, rng));
            cur = n.kids[pos];
            steps += 1;
        }
    }

    fn run(&mut self, limits: Limits) -> bool {
        while !self.unsat.is_empty() {
            if self.props >= limits.props || self.updates >= limits.updates {
                return false;
            }
            let root = self.unsat[self.rng.below(self.unsat.len() as u64) as usize];
            if self.nodes[root as usize].fixed {
                // A false assertion without variables.
                return false;
            }
            let (mv, steps) = self.select_move(root);
            self.props += steps.max(1);
            if let Some((var, v)) = mv {
                self.updates += self.update_cone(var, v);
            }
        }
        true
    }
}

/// Looks for values of the variables that make all `assertions` 1, with the operators of the
/// rewritten core only. Returns a value for each variable of the arena, or `None` when a limit
/// is reached or the terms have an operator of another kind. Variables that the assertions do
/// not reach are 0.
///
/// The values are not a proof: the caller evaluates them on the formula as read.
#[must_use]
pub fn search(a: &Arena, assertions: &[TermId], limits: Limits, seed: u64) -> Option<Vec<Bv>> {
    let mut e = Engine::new(a, assertions, seed)?;
    if !e.run(limits) {
        return None;
    }
    Some(
        a.vars()
            .iter()
            .enumerate()
            .map(|(v, &(_, w))| match e.var_node[v] {
                NOT_IN => Bv::zero(w),
                i => e.val[i as usize].clone(),
            })
            .collect(),
    )
}
