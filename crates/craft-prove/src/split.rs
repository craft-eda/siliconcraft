//! Proves an open goal `a == b` by the products of its two sides.
//!
//! A wide OR of large products has no node in common with one that synthesis grouped in another way: the
//! terms of several products are in one gate, and the OR is a product of sums. A solver has to learn for each
//! assignment of the inputs which product it is about. Asked about one product it is told so:
//!
//! 1. Each side is written as an OR of products ([`expand`]). The largest factor that is an OR is opened first,
//!    until [`PRODUCTS`] are there.
//! 2. Each product `p` of `a` is asked: `p & !b` is 0. Each one of `b` too: `p & !a` is 0.
//! 3. `a` is `(a & b) | (a & !b)`, and `b` is `(a & b) | (b & !a)`. Both second terms are 0, so both are `a & b`.
//!
//! The products and what joins them are new AND gates ([`Proof::gates`]). A gate is a definition, so nothing here is
//! trusted. The steps are those of every proof, in an order that matters: the equalities that hold by the shape
//! of the new gates come before any product is 0. After that the logic of a gate is the constant, and nothing
//! shows any more what it was made of. Then the products, and then the gates over them, which are constants by
//! their operands.
//!
//! One goal is one task on one solver. It starts from the merges so far. It stops when most of the first products stay
//! open, or when its conflicts are used, and then it gives nothing.
//!
//! Memory: the logic of one goal, [`PRODUCTS`] lists of factors for each side, and the solver.

use std::collections::{BTreeMap, BTreeSet};

use craft_kernel::Job;
use craft_sat::{Budget, SatSolver};

use crate::cone::{Cone, ConeError, Lit};
use crate::proof::{Proof, Rule};
use crate::sim::LazySim;
use crate::sweep::{Pass, first_rung};
use crate::task::{Goal, ProveError, ProveOpts, Verdict};

/// The products of one side, at most.
const PRODUCTS: usize = 64;

/// A goal is given up when more than one in [`OPEN`] of the products asked so far is open, after the first [`FIRST`].
const FIRST: usize = 8;
const OPEN: usize = 4;

/// A term of a factor, and the product with it in place of the factor.
type Part = (Lit, Option<usize>);

/// A product, and what it was opened to.
struct Product {
    factors: Vec<Lit>,
    /// The place of the factor that was opened, and for each of its terms the product, or `None` where
    /// a factor and its complement meet.
    opened: Option<(usize, Vec<Part>)>,
    /// The size of the largest factor that is an OR, and its place.
    widest: Option<(usize, usize)>,
}

/// The sizes of the logic of nodes, each found once.
struct Sizes<'a> {
    cone: &'a Cone,
    known: BTreeMap<u32, usize>,
    seen: Vec<u32>,
    walk: u32,
}

impl<'a> Sizes<'a> {
    fn new(cone: &'a Cone) -> Sizes<'a> {
        Sizes {
            cone,
            known: BTreeMap::new(),
            seen: vec![0; cone.len()],
            walk: 0,
        }
    }

    fn of(&mut self, n: u32) -> usize {
        if let Some(&s) = self.known.get(&n) {
            return s;
        }
        self.walk += 1;
        let mut size = 0;
        let mut stack = vec![n];
        while let Some(n) = stack.pop() {
            let seen = std::mem::replace(&mut self.seen[n as usize], self.walk);
            if seen != self.walk && self.cone.is_gate(n) {
                size += 1;
                stack.extend(self.cone.fanins(n).map(Lit::node));
            }
        }
        self.known.insert(n, size);
        size
    }

    fn product(&mut self, factors: Vec<Lit>) -> Product {
        let sums = factors.iter().enumerate().filter(|(_, f)| {
            f.is_compl() && self.cone.is_gate(f.node()) && !self.cone.is_xor(f.node())
        });
        let sums: Vec<(usize, u32)> = sums.map(|(i, f)| (i, f.node())).collect();
        let widest = sums.into_iter().map(|(i, n)| (self.of(n), i)).max();
        Product {
            factors,
            opened: None,
            widest,
        }
    }
}

/// The factors of `l`: the operands of the ANDs under it.
fn factors(cone: &Cone, l: Lit) -> Vec<Lit> {
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    let mut stack = vec![l];
    while let Some(l) = stack.pop() {
        if !seen.insert(l) {
            continue;
        }
        if !l.is_compl() && cone.is_gate(l.node()) && !cone.is_xor(l.node()) {
            let [a, b] = cone.fanins(l.node());
            stack.extend([b, a]);
        } else {
            out.push(l);
        }
    }
    out
}

/// `l` as an OR of products: the first is `l`, and those that are not opened are the terms.
fn expand(sizes: &mut Sizes<'_>, l: Lit) -> Vec<Product> {
    let whole = factors(sizes.cone, l);
    let mut all = vec![sizes.product(whole)];
    let mut terms = 1;
    loop {
        let open = all.iter().enumerate().filter(|(_, p)| p.opened.is_none());
        // Of two alike the first.
        let next = open.filter_map(|(k, p)| Some((p.widest?, std::cmp::Reverse(k))));
        let Some(((_, at), std::cmp::Reverse(k))) = next.max_by_key(|&((s, _), k)| (s, k)) else {
            return all;
        };
        let sum = factors(sizes.cone, !all[k].factors[at]);
        if terms + sum.len() - 1 > PRODUCTS {
            return all;
        }
        terms -= 1;
        let mut parts = Vec::with_capacity(sum.len());
        for part in sum {
            let mut of = all[k].factors.clone();
            of.remove(at);
            for f in factors(sizes.cone, !part) {
                if !of.contains(&f) {
                    of.push(f);
                }
            }
            if of.iter().any(|f| of.contains(&!*f)) {
                parts.push((!part, None));
            } else {
                terms += 1;
                parts.push((!part, Some(all.len())));
                all.push(sizes.product(of));
            }
        }
        all[k].opened = Some((at, parts));
    }
}

/// The gates of a proof.
struct Gates<'a> {
    cone: &'a mut Cone,
    made: BTreeMap<[Lit; 2], Lit>,
    /// What is equal by the shape of the gates.
    shape: Vec<[Lit; 2]>,
    /// What is a constant once the products are 0, in this order.
    follows: Vec<[Lit; 2]>,
}

impl Gates<'_> {
    fn and(&mut self, a: Lit, b: Lit) -> Result<Lit, ConeError> {
        let key = [a.min(b), a.max(b)];
        if let Some(&l) = self.made.get(&key) {
            return Ok(l);
        }
        let l = self.cone.and(a, b)?;
        self.made.insert(key, l);
        Ok(l)
    }

    fn product(&mut self, first: Lit, of: impl Iterator<Item = Lit>) -> Result<Lit, ConeError> {
        let mut all = first;
        for f in of {
            all = self.and(all, f)?;
        }
        Ok(all)
    }

    /// Whether `l & !other` is 0 by the products of `l`: the literal of `l & !other`, and those of the
    /// products with `!other`.
    fn side(
        &mut self,
        l: Lit,
        other: Lit,
        products: &[Product],
    ) -> Result<(Lit, Vec<Lit>), ConeError> {
        let mut gates = Vec::with_capacity(products.len());
        for p in products {
            gates.push(self.product(!other, p.factors.iter().copied())?);
        }
        let whole = self.and(l, !other)?;
        self.shape.push([whole, gates[0]]);
        // A product comes after the one that it is a part of.
        for (p, &gate) in products.iter().zip(&gates).rev() {
            let Some((at, parts)) = &p.opened else {
                continue;
            };
            let rest = p.factors.iter().enumerate().filter(|f| f.0 != *at);
            let rest = self.product(!other, rest.map(|f| *f.1))?;
            // `!(part 1) & !(part 2) & ..`
            let mut none: Option<Lit> = None;
            for &(term, k) in parts {
                let part = self.and(rest, term)?;
                self.shape.push([part, k.map_or(Lit::FALSE, |k| gates[k])]);
                none = Some(match none {
                    None => !part,
                    Some(before) => {
                        let both = self.and(before, !part)?;
                        self.follows.push([both, Lit::TRUE]);
                        both
                    }
                });
            }
            self.shape.push([gate, !none.unwrap_or(Lit::TRUE)]);
        }
        let terms = products.iter().zip(gates);
        let terms = terms.filter(|(p, _)| p.opened.is_none()).map(|t| t.1);
        Ok((whole, terms.collect()))
    }
}

/// Proves the literals `goal` of `cone` equal, with at most `limit` conflicts. The steps are over the cone and the gates
/// that are added to it. `None` when the goal is not proved.
///
/// A product that is not 0 refutes the goal. That is not said here: the split looks for a proof only, and the calls after
/// it ask the goal itself.
pub(crate) fn split(
    cone: &mut Cone,
    goal: [Lit; 2],
    opts: &ProveOpts,
    (solver, job): (&mut dyn SatSolver, &Job),
    limit: u64,
) -> Result<Option<Proof>, ProveError> {
    // `a == b` is `!a == !b`, and only one of the two is an OR of few products. A wrong one shows by its first
    // products.
    for compl in [false, true] {
        let mut own = cone.clone();
        let goal = goal.map(|l| l.flip(compl));
        let end = solver.stats().conflicts + limit / 2;
        let proof = one_way(&mut own, goal, opts, (&mut *solver, job), end)?;
        if proof.is_some() {
            *cone = own;
            return Ok(proof);
        }
    }
    Ok(None)
}

/// [`split`] for the products of the goal as it stands. No call starts that could take the conflicts of the
/// solver over `end`.
fn one_way(
    cone: &mut Cone,
    [a, b]: [Lit; 2],
    opts: &ProveOpts,
    (solver, job): (&mut dyn SatSolver, &Job),
    end: u64,
) -> Result<Option<Proof>, ProveError> {
    let mut sizes = Sizes::new(cone);
    let products = [a, b].map(|l| expand(&mut sizes, l));
    if products.iter().all(|p| p.len() == 1) {
        return Ok(None);
    }
    cone.second_side();
    let mut gates = Gates {
        cone,
        made: BTreeMap::new(),
        shape: Vec::new(),
        follows: Vec::new(),
    };
    let too_large = |_| ProveError::TooLarge;
    let both = gates.and(a, b).map_err(too_large)?;
    let [x, y] = &products;
    let mut terms = Vec::new();
    for (l, other, products) in [(a, b, x), (b, a, y)] {
        let (rest, own) = gates.side(l, other, products).map_err(too_large)?;
        let neither = gates.and(!both, !rest).map_err(too_large)?;
        gates.shape.push([l, !neither]);
        gates.follows.push([neither, !both]);
        terms.push(own);
    }
    let Gates { shape, follows, .. } = gates;

    let cone = &*cone;
    let mark = vec![true; cone.len()];
    let sim = LazySim::new(cone);
    let first = vec![0; cone.leaves() as usize];
    let mut pass = Pass::part(
        cone,
        (opts, &mark, &sim),
        first,
        (solver, job),
        (u64::MAX, 0),
    );
    pass.rehash(1..cone.end());
    for [x, y] in shape {
        let used = pass.miter.solver.stats().conflicts;
        if used.saturating_add(first_rung(opts)) > end {
            return Ok(None);
        }
        pass.miter.restart_if_due();
        let v = pass.decide(Goal::Equal(y, x), opts.budget, false)?;
        // These need hardly a conflict. One that is open says that the gates are beyond the solver.
        if !matches!(v, Verdict::Proved { .. }) {
            return Ok(None);
        }
    }
    // The two sides by turns: one can be easy and the other not.
    let long = terms.iter().map(Vec::len).max().unwrap_or(0);
    let mut open: Vec<Lit> = (0..long)
        .flat_map(|i| terms.iter().filter_map(move |t| t.get(i).copied()))
        .collect();
    let mut budget = first_rung(opts);
    loop {
        let asked = std::mem::take(&mut open);
        for (i, &p) in asked.iter().enumerate() {
            let used = pass.miter.solver.stats().conflicts;
            if (i >= FIRST && open.len() * OPEN > i) || used.saturating_add(budget) > end {
                return Ok(None);
            }
            pass.miter.restart_if_due();
            match pass.decide(Goal::Equal(Lit::FALSE, p), Budget::conflicts(budget), false)? {
                Verdict::Proved { .. } => {}
                // A product of one side without the other one.
                Verdict::Refuted(_) => return Ok(None),
                Verdict::Open(_) => open.push(p),
            }
        }
        if open.is_empty() {
            break;
        }
        // What the solver learnt about the other products leads it away from the few that are left.
        pass.miter.restart();
        budget = budget.saturating_mul(2);
    }
    let mut proof = std::mem::take(&mut pass.miter.proof);
    for [x, y] in follows {
        // The step is about the gate, so its own literal has no complement.
        proof.push(x.positive(), y.flip(x.is_compl()), Rule::Hash(0));
    }
    Ok(Some(proof))
}
