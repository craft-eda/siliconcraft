//! Proves two words of the two sides equal by the sums that they are.
//!
//! A product or a sum of products has no inner points that two circuits share below its result, and
//! a solver cannot prove one of more than a few bits. Its result bits are still one integer: when
//! `sum 2^i a_i = sum 2^i b_i` modulo `2^w`, then `a_i = b_i` for each of the `w` bits, because a
//! number below `2^w` has one binary form. The sum is rewritten with the adders of each side:
//!
//! - `s = x ^ y ^ z` is `x + y + z - 2 M(x, y, z)`,
//! - a carry `c = M(x, y, z)` is the same majority, with twice the weight of its sum, so the two
//!   cancel,
//!
//! down to products of operand bits, which the two sides share. This is the backward rewriting of
//! the algebraic checkers for multipliers (Ritirc, Biere and Kauers, FMCAD 2017; Kaufmann, Biere
//! and Kauers, FMCAD 2019) with one symbol for each majority, so that the final adder costs no
//! more than the others whatever its form.
//!
//! The search ([`Block`]) guesses which adders to use and where the word ends. What counts is
//! [`WordProof`], which is made only when
//!
//! 1. the solver proved every adder in it, in order: the output of a gate is the XOR or the
//!    majority of its inputs, for all values of the inputs, read through the merges that the proof
//!    had when the round started and the carries proved before it (`Block::prove_adders`);
//! 2. the difference of the two words minus the listed multiples of the equations of the adders
//!    has the polynomial 0 modulo `2^w` (`holds`).
//!
//! Limits: a block has a number of conflicts, rewrites and terms, never a time. A block that fails
//! gives nothing.

use std::collections::{BTreeMap, BTreeSet};

use sc_kernel::Job;
use sc_sat::{Budget, SatResult, SatSolver};

use crate::ProveError;
use crate::adders::{Adders, Bits, Found, Logic, inputs};
use crate::algebra::{Atom, Sum, carry_atom, zero_modulo};
use crate::cone::{Cone, ConeError, Lit};
use crate::linear::{Coef, Form};
use crate::miter::Miter;

/// Which output of an adder an equation is about.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Output {
    /// `x ^ y ^ z`.
    Sum,
    /// The majority of `x`, `y` and `z`.
    Carry,
}

/// One output of an adder in a [`WordProof`], with the multiple of its equation that the proof
/// uses: `out - x - y - z + 2 M(x, y, z) = 0` for a sum, `out - M(x, y, z) = 0` for a carry, where
/// `M` is the majority.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Adder {
    /// Which equation it is.
    pub output: Output,
    /// The output.
    pub out: Lit,
    /// The inputs `x`, `y` and `z`; a constant for an adder of two.
    pub of: [Lit; 3],
    /// The multiple, modulo `2^w`.
    pub times: Coef,
}

/// The proof that two words are equal.
///
/// Modulo `2^w`, `w` the number of bits: the sum of `2^i (a_i - b_i)` over `bits`, minus `times`
/// times the equation of each of `adders`, is 0. To see that, every node is read as the node that
/// the first `after` steps of the proof make equal to it; what the equations leave is expanded by
/// `!x = 1 - x`, `x & y = x y`, `x ^ y = x + y - 2 x y` and `x x = x`, the last node first, until
/// nothing is left.
///
/// Each of `adders` holds for all values of the leaves, given the first `after` steps and the
/// adders before it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WordProof {
    /// The steps of the proof that it reads nodes through.
    pub after: u32,
    /// The bits of the two words, the weight `2^i` at position `i`.
    pub bits: Vec<[Lit; 2]>,
    /// The adders, in the order in which each follows from those before it.
    pub adders: Vec<Adder>,
}

/// The conflicts of a call about an adder over its rows, and over the inputs of the logic.
const ROW_CONFLICTS: u64 = 1_000;
const INPUT_CONFLICTS: u64 = 5_000;

/// The conflicts of one block in all, and the rewrites. An adder takes 5 to 10 conflicts, and a
/// product of 64 bits has 12000.
const BLOCK_CONFLICTS: u64 = 400_000;
const BLOCK_REWRITES: usize = 4_000_000;

/// The terms of polynomials that the search of one block makes at most, and one expansion.
const BLOCK_TERMS: usize = 8_000_000;
const CALL_TERMS: usize = 1_000_000;

/// The pairs of nodes that a block asks beside its adders, those of one node, and the conflicts of
/// a call: the logic below them is decided, so an equal pair is easy.
const MERGES: usize = 100;
const MERGE_CONFLICTS: u64 = 50;
const MERGE_TRIES: usize = 4;

/// The attempts with other adders after one was refused.
const ATTEMPTS: usize = 12;

/// The bits that a start is tried with, and the fewest right bits that make a word.
const WINDOW: usize = 12;
const MIN_RIGHT: usize = 3;

/// The times a word is rewritten, each time with what the times before showed.
const PASSES: usize = 6;

/// The multiples of the facts of one side.
type Used = BTreeMap<u32, Coef>;

/// What the passes over a word so far have shown.
#[derive(Default)]
struct Learnt {
    /// The sums that the last pass used.
    sums: Option<BTreeSet<u32>>,
    /// The carries that are not taken for the gate they are about.
    wrong: BTreeSet<u32>,
}

/// How far two words are equal by the adders that were chosen.
struct Solved {
    /// The number of low bits that are right.
    right: usize,
    used: [Used; 2],
    /// The nodes that the bits after those keep, ascending.
    left: Vec<u32>,
}

/// The proof of one word.
pub(crate) struct Block<'a, 's> {
    adders: &'a Adders<'a>,
    solver: &'s mut dyn SatSolver,
    job: &'s Job,
    /// The facts that were refused and those that are proved, by side.
    bad: BTreeSet<(usize, u32)>,
    good: BTreeSet<(usize, u32)>,
    /// The conflicts of a call about an adder over its rows, and over the leaves of the logic.
    calls: [u64; 2],
    rewrites: usize,
    /// The terms of polynomials that may still be made.
    terms: usize,
}

impl<'a, 's> Block<'a, 's> {
    pub(crate) fn new(
        adders: &'a Adders<'a>,
        solver: &'s mut dyn SatSolver,
        job: &'s Job,
    ) -> Block<'a, 's> {
        Block {
            adders,
            solver,
            job,
            bad: BTreeSet::new(),
            good: BTreeSet::new(),
            calls: [ROW_CONFLICTS, INPUT_CONFLICTS],
            rewrites: BLOCK_REWRITES,
            terms: BLOCK_TERMS,
        }
    }

    fn spent(&self) -> bool {
        self.rewrites == 0 || self.terms == 0 || self.solver.stats().conflicts >= BLOCK_CONFLICTS
    }

    /// Proves the word `bits`, or the part of it that is right. The literals of the proof are of
    /// the logic of the block, and `after` is 0.
    ///
    /// The chain that a word was found by can start below the word, or go on above it: each start
    /// is tried with a few bits, and the longest right part is taken.
    pub(crate) fn prove(
        &mut self,
        bits: &Bits,
        merges: &mut Vec<[Lit; 2]>,
    ) -> Result<Option<WordProof>, ProveError> {
        let Some(first) = bits.iter().position(|[x, y]| x != y) else {
            return Ok(None);
        };
        let mut best = 0..0;
        let mut start = 0;
        while start + MIN_RIGHT < bits.len() && start <= first && !self.spent() {
            let near = (start + WINDOW).min(bits.len());
            let mut right = self.solve(&bits[start..near]).right;
            if right == near - start && near < bits.len() {
                right = right.max(self.solve(&bits[start..]).right);
            }
            if right >= MIN_RIGHT && start + right > best.end {
                best = start..start + right;
            }
            if best.end == bits.len() {
                break;
            }
            start = (start + 1).max(if right >= MIN_RIGHT { start + right } else { 0 });
        }
        if best.end < bits.len() && !self.spent() {
            let left = self.solve(&bits[best.start..]).left;
            self.merge(&left, merges)?;
        }
        if best.end <= first {
            return Ok(None);
        }
        self.prove_part(&bits[best])
    }

    /// Asks the solver whether nodes that stand in the way of a word equal earlier ones with the
    /// same values, and adds those that do to `merges`. The sweep did not ask them when they are
    /// over an open pair.
    fn merge(&mut self, left: &[u32], merges: &mut Vec<[Lit; 2]>) -> Result<(), ProveError> {
        let mut over = Over::new(self.adders.logic, None);
        let mut pairs = Vec::new();
        for &n in left {
            for m in self.adders.earlier(n).take(MERGE_TRIES) {
                pairs.push((n, m, over.node(n), over.node(m.node()).flip(m.is_compl())));
            }
        }
        pairs.truncate(MERGES);
        if over.full {
            return Ok(());
        }
        let mut solver = Miter::new(&over.cone, &mut *self.solver, self.job);
        let mut done = None;
        for (n, m, a, b) in pairs {
            if done == Some(n) || solver.solver.stats().conflicts >= BLOCK_CONFLICTS {
                continue;
            }
            solver.restart_if_due();
            let (x, y) = (solver.lit(a), solver.lit(b));
            let equal = x == y || {
                let r = solver.differ((a, b), (x, y), Budget::conflicts(MERGE_CONFLICTS))?;
                matches!(r, SatResult::Unsat(_))
            };
            if equal {
                solver.tie_goal((a, b), (x, y));
                merges.push([Lit::new(n, false), m]);
                done = Some(n);
            }
        }
        Ok(())
    }

    /// Proves the word `bits` or its low bits, with other adders when some are refused.
    fn prove_part(&mut self, mut bits: &[[Lit; 2]]) -> Result<Option<WordProof>, ProveError> {
        let mut dropped = 0;
        for _ in 0..ATTEMPTS {
            if self.spent() || bits.len() < MIN_RIGHT || bits.iter().all(|[x, y]| x == y) {
                return Ok(None);
            }
            let s = self.solve(bits);
            if s.right < bits.len() {
                // Without the refused adders another part may be right: when that is worse, the
                // top bit goes, whose carry can depend on the range of the whole word.
                if !self.bad.is_empty() && dropped < 4 {
                    dropped += 1;
                    self.bad.clear();
                    bits = &bits[..bits.len() - 1];
                } else {
                    bits = &bits[..s.right];
                }
                continue;
            }
            let adders = self.net(&s.used);
            if !self.prove_adders(&adders)? {
                continue;
            }
            let proof = WordProof {
                after: 0,
                bits: bits.to_vec(),
                adders: adders.iter().map(|a| a.adder).collect(),
            };
            return Ok(holds(self.adders.logic, &proof).then_some(proof));
        }
        Ok(None)
    }

    // ------------------------------------------------------------------ the search

    /// Rewrites the bits of one side to atoms, from the last node to the first.
    ///
    /// The first pass knows a carry only when it meets it; which of several adders a carry belongs
    /// to shows when its sum is rewritten. So the next pass takes only the carries whose sum the
    /// pass before used, and other ones for gates that gave a majority which no sum took.
    fn rewrite(&mut self, side: usize, bits: &[[Lit; 2]]) -> (Form<Atom>, Used) {
        let w = u32::try_from(bits.len()).unwrap_or(Coef::BITS);
        let found = &self.adders.sides[side];
        let last = bits.last().map_or(0, |b| b[side].node());
        let mut learnt = Learnt::default();
        let mut pass = 0;
        loop {
            pass += 1;
            let mut sum = Sum::new(self.adders.logic, Some(found), w);
            let mut used = Used::new();
            for (i, b) in (0..).zip(bits) {
                sum.lit(b[side], Coef::ONE.wrapping_shl(i));
            }
            let mut seen = BTreeSet::new();
            while let Some(((_, n), c)) = sum.open.pop_last() {
                self.rewrites = self.rewrites.saturating_sub(1);
                if self.rewrites == 0 {
                    break;
                }
                let Some(k) = self.choose(side, &sum, (n, c, last), &learnt) else {
                    sum.leaf(n, c);
                    continue;
                };
                let f = &found.facts[k as usize];
                // `c n` is `c out`, or `c - c out` for a complement.
                let c = if f.out.is_compl() {
                    sum.atoms.add_constant(c);
                    c.wrapping_neg()
                } else {
                    c
                };
                used.insert(k, c);
                match f.output {
                    Output::Sum => {
                        seen.insert(k);
                        for l in f.of {
                            sum.lit(l, c);
                        }
                        sum.majority(f.of, c.wrapping_mul(Coef::TWO).wrapping_neg());
                    }
                    Output::Carry => sum.majority(f.of, c),
                }
            }
            // A majority that is left was given by a gate that agrees with it by the range of the
            // word, when that gate agrees with another one too.
            let wrong = |k: &u32| {
                let f = &found.facts[*k as usize];
                let others = found.carries.get(&f.out.node()).into_iter().flatten();
                f.output == Output::Carry
                    && sum.atoms.coefficient(&carry_atom(inputs(f.of))) != Coef::ZERO
                    && others.filter(|o| !learnt.wrong.contains(o)).count() > 1
            };
            let more: Vec<u32> = used.keys().copied().filter(wrong).collect();
            if pass == PASSES || (more.is_empty() && learnt.sums.as_ref() == Some(&seen)) {
                return (sum.atoms, used);
            }
            learnt.wrong.extend(more);
            learnt.sums = Some(seen);
        }
    }

    /// The fact by which `c` times node `n` is rewritten, or `None` for an atom. `last` is the last
    /// bit of the word.
    fn choose(
        &self,
        side: usize,
        sum: &Sum<'_>,
        (n, c, last): (u32, Coef, u32),
        learnt: &Learnt,
    ) -> Option<u32> {
        let found: &Found = &self.adders.sides[side];
        let fact = |k: u32| &found.facts[k as usize];
        let key = |k: u32| inputs(fact(k).of);
        let of = |m: &BTreeMap<u32, Vec<u32>>| -> Vec<u32> {
            let all = m.get(&n).into_iter().flatten().copied();
            all.filter(|&k| !self.bad.contains(&(side, k))).collect()
        };
        let mut carries = of(&found.carries);
        carries.retain(|k| !learnt.wrong.contains(k));
        if let Some(sums) = &learnt.sums {
            carries.retain(|&k| found.sums_of(key(k)).iter().any(|s| sums.contains(s)));
        }
        let own = of(&found.sums);
        // A sum whose carry waits in the form with the weight that cancels, or with any.
        let there = |k: u32| sum.atoms.coefficient(&carry_atom(key(k)));
        let two = c.wrapping_mul(Coef::TWO);
        let twice = |x: Coef, y: Coef| {
            sum.atoms.reduce(x) == sum.atoms.reduce(y)
                || sum.atoms.reduce(x) == sum.atoms.reduce(y.wrapping_neg())
        };
        let waits: Vec<u32> = own
            .iter()
            .copied()
            .filter(|&k| there(k) != Coef::ZERO)
            .collect();
        // The last bit of a word is a sum. That of a signed product agrees with a carry too, by the
        // range of the word.
        let top = sum.atoms.reduce(two) == Coef::ZERO;
        if carries.is_empty() || !waits.is_empty() || (n == last && !own.is_empty()) {
            let known = |k: &u32| {
                let all = found.carries_of(key(*k)).iter();
                all.copied().any(|c| !self.bad.contains(&(side, c)))
            };
            let exact = waits.iter().find(|&&k| twice(there(k), two));
            return exact
                .or(waits.first())
                .or_else(|| own.iter().find(|k| known(k)))
                .or(if top { own.last() } else { None })
                .copied();
        }
        // A carry whose sum is in the form with half the weight, then with any, then one whose
        // majority is in the form.
        let half = |k: u32, exact: bool| {
            found.sums_of(key(k)).iter().any(|&s| {
                let s = fact(s).out.node();
                let d = sum.open.coefficient(&(found.rank[s as usize], s));
                d != Coef::ZERO && (!exact || twice(d.wrapping_mul(Coef::TWO), c))
            })
        };
        let find = |f: &dyn Fn(u32) -> bool| carries.iter().copied().find(|&k| f(k));
        find(&|k| half(k, true))
            .or_else(|| find(&|k| half(k, false)))
            .or_else(|| find(&|k| there(k) != Coef::ZERO))
            .or(carries.first().copied())
    }

    /// Rewrites both words and finds how many low bits are equal.
    fn solve(&mut self, bits: &[[Lit; 2]]) -> Solved {
        let w = u32::try_from(bits.len()).unwrap_or(Coef::BITS);
        let (mut rest, a) = self.rewrite(0, bits);
        let logic = self.adders.logic;
        let (other, b) = self.rewrite(1, bits);
        rest.add_constant(other.constant().wrapping_neg());
        for (atom, c) in other.terms() {
            rest.add(atom.clone(), c.wrapping_neg());
        }
        let mut out = Solved {
            right: rest.trailing_zeros().min(w) as usize,
            used: [a, b],
            left: Vec::new(),
        };
        if out.right == bits.len() || self.rewrites == 0 {
            return out;
        }
        // A majority that is left can be a deep function: the bits below it are tried alone.
        let deep = rest.terms().filter(|(a, _)| matches!(a, Atom::Majority(_)));
        let below = deep.map(|(_, c)| c.trailing_zeros()).min().unwrap_or(w);
        for w in [w, below] {
            let mut left = self.terms.min(CALL_TERMS);
            self.terms -= left;
            out.right = out
                .right
                .max(zero_modulo(logic, &rest, w, &mut left) as usize);
            self.terms += left;
        }
        let near = |c: Coef| c.trailing_zeros() as usize <= out.right + 1;
        for (atom, _) in rest.terms().filter(|t| near(t.1)) {
            match *atom {
                Atom::Node(n) => out.left.push(n),
                Atom::Product(x, y) => out.left.extend([x, y]),
                Atom::Majority(k) => out.left.extend(k),
            }
        }
        out.left.sort_unstable();
        out.left.dedup();
        out
    }

    /// The adders of both sides with the multiples that are left when the two are subtracted, in
    /// the order of the nodes of each side.
    fn net(&self, used: &[Used; 2]) -> Vec<Net> {
        type Key = (Output, Lit, [Lit; 3]);
        let mut all: BTreeMap<Key, Net> = BTreeMap::new();
        let mut at = 0;
        for (side, used) in used.iter().enumerate() {
            let found = &self.adders.sides[side];
            let mut list: Vec<(u32, u32)> = used
                .keys()
                .map(|&k| (found.rank[found.facts[k as usize].out.node() as usize], k))
                .collect();
            list.sort_unstable();
            for (_, k) in list {
                let fact = found.facts[k as usize];
                let times = if side == 0 {
                    used[&k]
                } else {
                    used[&k].wrapping_neg()
                };
                at += 1;
                let e = all.entry((fact.output, fact.out, fact.of));
                e.and_modify(|n| n.adder.times = n.adder.times.wrapping_add(times))
                    .or_insert(Net {
                        at,
                        side,
                        k,
                        gate: fact.gate,
                        adder: Adder {
                            output: fact.output,
                            out: fact.out,
                            of: fact.of,
                            times,
                        },
                    });
            }
        }
        let mut out: Vec<Net> = all.into_values().collect();
        out.retain(|n| n.adder.times != Coef::ZERO);
        out.sort_unstable_by_key(|n| n.at);
        out
    }

    // ------------------------------------------------------------------ the adders

    /// Asks the solver whether each adder is one, and tells whether all are. One that is not, or
    /// that the budget leaves open, is refused from here on.
    ///
    /// The inputs of the adders, the rows, are free variables first: the logic of an adder that a
    /// circuit has as such ends at them, and the call is small. An adder that needs what is below
    /// its rows is asked again over the leaves of the logic.
    fn prove_adders(&mut self, adders: &[Net]) -> Result<bool, ProveError> {
        let rows: BTreeSet<u32> = adders
            .iter()
            .flat_map(|a| a.adder.of)
            .map(Lit::node)
            .collect();
        let open = self.ask(
            adders,
            Some(&rows),
            (0..adders.len()).collect(),
            self.calls[0],
        )?;
        let open = if open.is_empty() {
            open
        } else {
            self.ask(adders, None, open, self.calls[1])?
        };
        // What was proved after an adder that is open may rest on it.
        let end = open.first().copied().unwrap_or(adders.len());
        self.good
            .extend(adders[..end].iter().map(|a| (a.side, a.k)));
        self.bad
            .extend(open.iter().map(|&i| (adders[i].side, adders[i].k)));
        Ok(open.is_empty())
    }

    /// Asks the adders at the positions `ask`, over the logic that ends at `rows` or at its
    /// leaves. Gives the positions that are not proved. A carry stands for the majority of its
    /// inputs in the logic of every adder after it.
    fn ask(
        &mut self,
        adders: &[Net],
        rows: Option<&BTreeSet<u32>>,
        ask: Vec<usize>,
        budget: u64,
    ) -> Result<Vec<usize>, ProveError> {
        let mut over = Over::new(self.adders.logic, rows);
        let claims: Vec<[Lit; 2]> = adders.iter().map(|a| over.claim(a)).collect();
        if over.full {
            return Ok(ask);
        }
        let mut m = Miter::new(&over.cone, &mut *self.solver, self.job);
        let mut open = Vec::new();
        for i in ask {
            let [a, b] = claims[i];
            if self.good.contains(&(adders[i].side, adders[i].k)) {
                continue;
            }
            if m.solver.stats().conflicts >= BLOCK_CONFLICTS {
                open.push(i);
                continue;
            }
            m.restart_if_due();
            let (x, y) = (m.lit(a), m.lit(b));
            if x == y {
                continue;
            }
            match m.differ((a, b), (x, y), Budget::conflicts(budget))? {
                SatResult::Unsat(_) => m.tie_goal((a, b), (x, y)),
                SatResult::Sat(_) | SatResult::Exhausted => open.push(i),
            }
        }
        Ok(open)
    }
}

/// An adder with its net multiple, and where it was found.
struct Net {
    at: u32,
    side: usize,
    k: u32,
    gate: u32,
    adder: Adder,
}

/// The logic of some adders over free rows, or over the leaves.
struct Over<'a> {
    logic: &'a Logic,
    rows: Option<&'a BTreeSet<u32>>,
    cone: Cone,
    leaves: u32,
    full: bool,
    /// The literal of a node that is not replaced: a row, a leaf, or a carry that stands for the
    /// majority of its inputs.
    of: BTreeMap<u32, Lit>,
    /// The literal of a gate.
    gates: BTreeMap<u32, Lit>,
}

impl<'a> Over<'a> {
    fn new(logic: &'a Logic, rows: Option<&'a BTreeSet<u32>>) -> Over<'a> {
        let leaves = u32::try_from(logic.cone.len()).unwrap_or(u32::MAX);
        Over {
            logic,
            rows,
            cone: Cone::new(leaves, 0),
            leaves: 0,
            full: false,
            of: BTreeMap::from([(0, Lit::FALSE)]),
            gates: BTreeMap::new(),
        }
    }

    /// The two literals that are equal when `a` is an adder: the gate, made of what it reads, and
    /// the XOR or majority of the inputs.
    fn claim(&mut self, a: &Net) -> [Lit; 2] {
        let gate = self.gate(a.gate);
        let inv = self.logic.to[a.gate as usize].is_compl() ^ a.adder.out.is_compl();
        let [x, y, z] = a.adder.of.map(|l| self.node(l.node()).flip(l.is_compl()));
        let p = self.add(true, x, y);
        let want = match a.adder.output {
            Output::Sum => self.add(true, p, z),
            Output::Carry => {
                let (g, t) = (self.add(false, x, y), self.add(false, p, z));
                let m = !self.add(false, !g, !t);
                self.of
                    .insert(a.adder.out.node(), m.flip(a.adder.out.is_compl()));
                m
            }
        };
        [gate.flip(inv), want]
    }

    fn add(&mut self, xor: bool, a: Lit, b: Lit) -> Lit {
        let l = if xor {
            self.cone.xor(a, b)
        } else {
            self.cone.and(a, b)
        };
        self.made(l)
    }

    /// The literal of a node that was just made. A cone that is full gives none, and then no
    /// claim over it counts.
    fn made(&mut self, l: Result<Lit, ConeError>) -> Lit {
        self.full |= l.is_err();
        l.unwrap_or(Lit::FALSE)
    }

    /// The literal of `n`, which is not replaced, if it is known or free.
    fn known(&mut self, n: u32) -> Option<Lit> {
        if let Some(&l) = self.of.get(&n) {
            return Some(l);
        }
        let free = !self.logic.cone.is_gate(n) || self.rows.is_some_and(|r| r.contains(&n));
        free.then(|| {
            let l = self.cone.leaf(self.leaves);
            let l = self.made(l);
            self.leaves += 1;
            self.of.insert(n, l);
            l
        })
    }

    /// The literal of `n`, which is not replaced.
    fn node(&mut self, n: u32) -> Lit {
        match self.known(n) {
            Some(l) => l,
            None => self.gate(n),
        }
    }

    /// Gate `n` made of what it reads, whatever stands for `n` itself. A gate is made of the gates
    /// as they were given over rows, and of the nodes that stand for them over the leaves.
    fn gate(&mut self, n: u32) -> Lit {
        let mut stack = vec![n];
        while let Some(&g) = stack.last() {
            if self.gates.contains_key(&g) {
                stack.pop();
                continue;
            }
            let mut of = [Lit::FALSE; 2];
            let mut ready = true;
            for (l, f) in of.iter_mut().zip(self.logic.cone.fanins(g)) {
                let to = self.logic.canon(f);
                let below = if self.rows.is_some() {
                    f.node()
                } else {
                    to.node()
                };
                if let Some(k) = self.known(to.node()) {
                    *l = k.flip(to.is_compl());
                } else if let Some(&k) = self.gates.get(&below) {
                    *l = k.flip(if self.rows.is_some() { f } else { to }.is_compl());
                } else {
                    stack.push(below);
                    ready = false;
                }
            }
            if ready {
                let l = self.add(self.logic.cone.is_xor(g), of[0], of[1]);
                self.gates.insert(g, l);
                stack.pop();
            }
        }
        self.gates[&n]
    }
}

/// Whether the sum that `proof` states is 0 modulo `2^w`. It rests on nothing that the search
/// found out: it adds up the equations that are listed and expands what is left.
fn holds(logic: &Logic, proof: &WordProof) -> bool {
    let w = u32::try_from(proof.bits.len()).unwrap_or(u32::MAX);
    if w > Coef::BITS {
        return false;
    }
    let mut sum = Sum::new(logic, None, w);
    for (i, &[a, b]) in (0..).zip(&proof.bits) {
        let c = Coef::ONE.wrapping_shl(i);
        sum.lit(a, c);
        sum.lit(b, c.wrapping_neg());
    }
    for a in &proof.adders {
        let c = a.times;
        sum.lit(a.out, c.wrapping_neg());
        match a.output {
            Output::Sum => {
                for l in a.of {
                    sum.lit(l, c);
                }
                sum.majority(a.of, c.wrapping_mul(Coef::TWO).wrapping_neg());
            }
            Output::Carry => sum.majority(a.of, c),
        }
    }
    zero_modulo(logic, &sum.atoms, w, &mut { CALL_TERMS }) == w
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, reason = "tests")]

    use sc_sat::BatSolver;

    use super::*;

    /// The bits of each operand, and the leaves.
    const N: usize = 12;
    const LEAVES: u32 = 24;

    /// The one assignment under which a carry is wrong: bit `i` for leaf `i`.
    const RARE: u32 = 0x00b5_37c9;

    /// `x + y` as a ripple adder on both sides, the second in other gates. With `wrong` the carry
    /// out of that bit of the second is complemented under [`RARE`].
    fn adders(wrong: Option<usize>) -> (Cone, Vec<[Lit; 2]>) {
        let mut c = Cone::new(LEAVES, 0);
        let x: Vec<Lit> = (0..LEAVES).map(|i| c.leaf(i).unwrap()).collect();
        let mut sums = Vec::new();
        for side in 0..2 {
            if side == 1 {
                c.second_side();
            }
            let (mut k, mut sum) = (Lit::FALSE, Vec::new());
            for i in 0..N {
                let (a, b) = (x[i], x[N + i]);
                let p = c.xor(a, b).unwrap();
                sum.push(c.xor(p, k).unwrap());
                let g = c.and(a, b).unwrap();
                let t = if side == 0 {
                    c.and(p, k).unwrap()
                } else {
                    let (u, v) = (c.and(a, k).unwrap(), c.and(b, k).unwrap());
                    !c.and(!u, !v).unwrap()
                };
                k = !c.and(!g, !t).unwrap();
                if side == 1 && wrong == Some(i) {
                    let all = (0..x.len()).fold(Lit::TRUE, |m, j| {
                        c.and(m, x[j].flip(RARE >> j & 1 == 0)).unwrap()
                    });
                    k = c.xor(k, all).unwrap();
                }
            }
            sum.push(k);
            sums.push(sum);
        }
        let pairs = sums[0].iter().zip(&sums[1]).map(|(&a, &b)| [a, b]);
        let pairs = pairs.collect();
        (c, pairs)
    }

    fn logic(c: &Cone, goals: &[[Lit; 2]]) -> Logic {
        let roots = goals.iter().flatten().map(|l| l.node());
        Logic::new(c, &vec![true; c.len()], |l| l, roots)
    }

    /// Runs `f` on a block over the longest word of the logic, with no pattern but the random ones.
    fn with_block<T>(logic: &Logic, f: impl FnOnce(&mut Block<'_, '_>, &Bits) -> T) -> T {
        let adders = Adders::new(logic, (1, &[]), &|_| 0).unwrap();
        let words = adders.words();
        let (mut solver, job) = (BatSolver::new(), Job::default());
        f(&mut Block::new(&adders, &mut solver, &job), &words[0])
    }

    /// The value of every node of the logic under [`RARE`].
    fn rare(logic: &Logic) -> Vec<bool> {
        let mut v = vec![false; logic.cone.len()];
        for n in 1..logic.cone.len() {
            let k = u32::try_from(n).unwrap();
            v[n] = if let Some(i) = logic.cone.leaf_of(k) {
                RARE >> i & 1 == 1
            } else {
                let [a, b] = logic.cone.fanins(k);
                let [a, b] = [a, b].map(|l| v[l.node() as usize] ^ l.is_compl());
                if logic.cone.is_xor(k) { a ^ b } else { a & b }
            };
        }
        v
    }

    #[test]
    fn a_carry_that_is_wrong_under_one_assignment_is_refused() {
        for wrong in [None, Some(3), Some(7), Some(10)] {
            let (c, goals) = adders(wrong);
            let logic = logic(&c, &goals);
            let proof = with_block(&logic, |b, bits| b.prove(bits, &mut Vec::new()).unwrap());
            let v = rare(&logic);
            let value = |l: Lit| v[l.node() as usize] ^ l.is_compl();
            let proof = proof.unwrap();
            for [a, b] in &proof.bits {
                assert_eq!(value(*a), value(*b), "{wrong:?}");
            }
            // The bits up to the wrong carry are a word still.
            let right = wrong.map_or(N, |k| k + 1);
            assert!(
                proof.bits.len() + 1 >= right,
                "{wrong:?}: {}",
                proof.bits.len()
            );
        }
    }

    #[test]
    fn adders_that_the_budget_leaves_open_are_not_used() {
        let (c, goals) = adders(None);
        let logic = logic(&c, &goals);
        let proof = with_block(&logic, |b, bits| {
            b.calls = [0, 0];
            b.prove(bits, &mut Vec::new()).unwrap()
        });
        // A word this short is a polynomial that needs no adder.
        assert!(proof.is_none_or(|p| p.adders.is_empty()));
    }

    /// A list with one entry that is no adder, whichever output it is about and wherever it is.
    #[test]
    fn an_entry_that_is_no_adder_is_refused() {
        let (c, goals) = adders(None);
        let logic = logic(&c, &goals);
        for at in 0..24 {
            with_block(&logic, |b, bits| {
                let used = b.solve(bits).used;
                let mut list = b.net(&used);
                assert!(b.prove_adders(&list).unwrap());
                b.good.clear();
                let at = at % list.len();
                list[at].adder.out = !list[at].adder.out;
                assert!(!b.prove_adders(&list).unwrap(), "{:?}", list[at].adder);
                let refused = (list[at].side, list[at].k);
                assert!(b.bad.contains(&refused) && !b.good.contains(&refused));
            });
        }
    }

    #[test]
    fn a_list_that_is_not_the_difference_is_refused() {
        let (c, goals) = adders(None);
        let logic = logic(&c, &goals);
        let proof = with_block(&logic, |b, bits| b.prove(bits, &mut Vec::new()).unwrap());
        let proof = proof.unwrap();
        assert!(holds(&logic, &proof));
        let refused = |what: &str, change: &dyn Fn(&mut WordProof)| {
            let mut p = proof.clone();
            change(&mut p);
            assert!(!holds(&logic, &p), "{what}");
        };
        // The equation of an adder with another input is not 0.
        for k in 0..proof.adders.len() {
            refused("another input", &|p| p.adders[k].of[2] = !p.adders[k].of[2]);
        }
        let last = proof.bits.len() - 1;
        refused("a complemented top bit", &|p| {
            p.bits[last][1] = !p.bits[last][1];
        });
        refused("two bits that change places", &|p| {
            let b = p.bits[last][1];
            p.bits[last][1] = p.bits[last - 1][1];
            p.bits[last - 1][1] = b;
        });
        refused("one bit more", &|p| p.bits.push([Lit::FALSE, Lit::TRUE]));
        refused("more bits than a number has", &|p| {
            p.bits.resize(300, [Lit::FALSE; 2]);
        });
    }
}
