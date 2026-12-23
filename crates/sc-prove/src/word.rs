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
//! The search (`Block`) guesses which adders to use and where the word ends. What counts is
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
    /// A gate that the node of `out` stands for, and whose logic shows the adder.
    pub gate: u32,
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

/// The rewrites and the terms of a block for each node of its logic, and for a small logic.
const NODE_WORK: usize = 256;
const LEAST_WORK: usize = 400_000;

/// The rewrites and terms that count as one unit of work of the job, as a conflict does.
const UNIT: usize = 1_000;

/// The terms of polynomials that the search of one block makes at most, an eighth of them in one
/// expansion, and those of the last check.
const BLOCK_TERMS: usize = 8_000_000;
const CHECK_TERMS: usize = 1_000_000;

/// The attempts with other adders after one was refused.
const ATTEMPTS: usize = 16;

/// The top bits that are left out for a trial.
const DROPS: usize = 4;

/// The terms of a difference that is looked at for more adders, at most.
const CLOSE_TERMS: usize = 4_096;

/// The bits that a start is tried with, and the fewest right bits that make a word.
const WINDOW: usize = 12;
const WINDOW_PART: usize = 4;
const MIN_RIGHT: usize = 3;

/// The times a word is rewritten, each time with what the times before showed.
const PASSES: usize = 6;

/// The side of an adder that no side showed.
const EXTRA: usize = 2;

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

/// An adder that no side showed: the output that it is about, the output and the inputs.
type Guess = (Output, Lit, [Lit; 3]);

/// The adder that makes the terms of `form` with the weight `2^z`, its lowest bit, even: the last
/// node of at most three, as the XOR of the others, or the only node next to a majority. With the
/// coefficient of that node.
fn lowest(form: &Form<Atom>, z: u32) -> Option<(Guess, Coef)> {
    let low: Vec<(&Atom, Coef)> = form
        .terms()
        .filter(|(_, c)| c.trailing_zeros() == z)
        .take(4)
        .collect();
    let mut nodes: Vec<(u32, Coef)> = Vec::new();
    let mut carry = None;
    for (a, c) in &low {
        match **a {
            Atom::Node(n) => nodes.push((n, *c)),
            Atom::Product(x, y) => carry = Some([0, x, y]),
            Atom::Majority(k) => carry = Some(k),
        }
    }
    let (n, c) = nodes.iter().copied().max_by_key(|e| e.0)?;
    let (output, of) = match (carry, low.len()) {
        (Some(k), 2) => (Output::Carry, k),
        (None, 1..=3) => {
            let mut k = [0; 3];
            let others = nodes.iter().map(|e| e.0).filter(|&m| m != n);
            for (k, m) in k.iter_mut().rev().zip(others) {
                *k = m;
            }
            (Output::Sum, k)
        }
        _ => return None,
    };
    // The bit of the constant is the complement.
    let compl = form.constant().trailing_zeros() == z;
    let of = of.map(|k| Lit::new(k, false));
    Some(((output, Lit::new(n, compl), of), c))
}

/// How far two words are equal by the adders that were chosen.
struct Solved {
    /// The number of low bits that are right.
    right: usize,
    used: [Used; 2],
    /// What the two forms still differed by, as adders by their numbers in [`Block::extra`].
    extra: Vec<(u32, Coef)>,
}

/// The proof of one word.
pub(crate) struct Block<'a, 's> {
    adders: &'a Adders<'a>,
    solver: &'s mut dyn SatSolver,
    job: &'s Job,
    /// The facts that were refused, by side.
    bad: BTreeSet<(usize, u32)>,
    /// The adders that a difference of the two forms asked for; their side in `bad` is [`EXTRA`].
    extra: Vec<Guess>,
    /// The conflicts of a call about an adder over its rows, and over the leaves of the logic.
    calls: [u64; 2],
    rewrites: usize,
    /// The terms of polynomials that may still be made, and those of one expansion.
    terms: usize,
    call_terms: usize,
}

impl<'a, 's> Block<'a, 's> {
    pub(crate) fn new(
        adders: &'a Adders<'a>,
        solver: &'s mut dyn SatSolver,
        job: &'s Job,
    ) -> Block<'a, 's> {
        let most = LEAST_WORK + NODE_WORK * adders.logic.cone.len();
        Block {
            adders,
            solver,
            job,
            bad: BTreeSet::new(),
            extra: Vec::new(),
            calls: [ROW_CONFLICTS, INPUT_CONFLICTS],
            rewrites: BLOCK_REWRITES.min(most),
            terms: BLOCK_TERMS.min(most),
            call_terms: BLOCK_TERMS.min(most) / 8,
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
    pub(crate) fn prove(&mut self, bits: &Bits) -> Result<Option<WordProof>, ProveError> {
        let Some(first) = bits.iter().position(|[x, y]| x != y) else {
            return Ok(None);
        };
        let mut best = 0..0;
        let mut start = 0;
        while start + MIN_RIGHT < bits.len() && start <= first && !self.spent() {
            let near = (start + WINDOW).min(bits.len());
            // A start is a guess, and most are wrong: it gets a part of the terms of an expansion.
            let most = self.call_terms;
            self.call_terms = most / WINDOW_PART;
            let right = self.solve(&bits[start..near]);
            self.call_terms = most;
            let mut right = right?.right;
            if right == near - start && near < bits.len() {
                right = right.max(self.solve(&bits[start..])?.right);
                right = self.longer(&bits[start..], right)?;
            }
            if right >= MIN_RIGHT && start + right > best.end {
                best = start..start + right;
            }
            if best.end == bits.len() {
                break;
            }
            start = (start + 1).max(if right >= MIN_RIGHT { start + right } else { 0 });
        }
        if best.end <= first {
            return Ok(None);
        }
        self.prove_part(&bits[best])
    }

    /// How many low bits of `bits` are right, when `right` are: the word that ends with the next bit is
    /// tried, as long as that is right. The end of a word is rewritten in another way than its middle,
    /// and only the terms of its own weight are left there. The sign rows of a product can leave more
    /// in the whole word than an expansion can hold. Half of what the block has left stays for the proof
    /// of what is right.
    fn longer(&mut self, bits: &[[Lit; 2]], mut right: usize) -> Result<usize, ProveError> {
        let keep = (self.rewrites / 2, self.terms / 2);
        while right >= MIN_RIGHT
            && right < bits.len()
            && self.rewrites > keep.0
            && self.terms > keep.1
        {
            let next = self.solve(&bits[..=right])?.right;
            if next <= right {
                break;
            }
            right = next;
        }
        Ok(right)
    }

    /// Proves the word `bits` or its low bits, with other adders when some are refused.
    fn prove_part(&mut self, mut bits: &[[Lit; 2]]) -> Result<Option<WordProof>, ProveError> {
        // The bits below the weight of every adder that the last attempt refused.
        let mut below = 0;
        let mut dropped = 0;
        for _ in 0..ATTEMPTS {
            if self.spent() || bits.len() < MIN_RIGHT || bits.iter().all(|[x, y]| x == y) {
                return Ok(None);
            }
            let s = self.solve(bits)?;
            if s.right < bits.len() {
                // Other adders can do for the refused ones. If they do not, the refused ones can
                // come from the top bit, whose carry can depend on the range of the whole word: a
                // word without it is tried with all adders again. At last the bits below every
                // refused adder are right without them.
                let next = s.right.max(below);
                if next + 1 < bits.len() && !self.bad.is_empty() && dropped < DROPS {
                    dropped += 1;
                    self.bad.clear();
                    bits = &bits[..bits.len() - 1];
                } else {
                    bits = &bits[..next];
                    below = 0;
                }
                continue;
            }
            let adders = self.net(&s);
            if let Some(weight) = self.prove_adders(&adders)? {
                below = weight.min(bits.len() - 1);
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
    fn solve(&mut self, bits: &[[Lit; 2]]) -> Result<Solved, ProveError> {
        let before = self.rewrites + self.terms;
        let out = self.compare(bits);
        // The job is charged for the search too, and can stop it here.
        let done = (before - self.rewrites - self.terms).div_ceil(UNIT);
        self.job.charge(u64::try_from(done).unwrap_or(u64::MAX))?;
        Ok(out)
    }

    /// [`Block::solve`] without the account.
    fn compare(&mut self, bits: &[[Lit; 2]]) -> Solved {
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
            extra: Vec::new(),
        };
        if out.right == bits.len() || self.rewrites == 0 {
            return out;
        }
        let (closed, extra) = self.close(&rest, w);
        if closed == bits.len() {
            out.right = closed;
            out.extra = extra;
            return out;
        }
        // A majority that is left can be a deep function: the bits below it are tried alone.
        let deep = rest.terms().filter(|(a, _)| matches!(a, Atom::Majority(_)));
        let below = deep.map(|(_, c)| c.trailing_zeros()).min().unwrap_or(w);
        for w in [w, below] {
            let mut left = self.terms.min(self.call_terms);
            self.terms -= left;
            out.right = out
                .right
                .max(zero_modulo(logic, &rest, w, &mut left) as usize);
            self.terms += left;
        }
        if closed > out.right {
            out.right = closed;
            out.extra = extra;
        }
        out
    }

    /// Makes the lowest bits of a difference 0 with adders that the two sides did not show: where the
    /// lowest bit is the sum of at most three nodes, the last of them is the XOR of the others; and
    /// where it is that of a node and a majority, the node is the carry. Gives the number of low
    /// bits that are 0 then, and the adders with their multiples.
    ///
    /// Each adder is a guess, as those of the two sides are: the solver decides.
    fn close(&mut self, rest: &Form<Atom>, w: u32) -> (usize, Vec<(u32, Coef)>) {
        let mut sum = Sum::new(self.adders.logic, None, w);
        sum.atoms = rest.clone();
        let mut extra = Vec::new();
        loop {
            let z = sum.atoms.trailing_zeros().min(w);
            let guess = if z == w || sum.atoms.len() > CLOSE_TERMS {
                None
            } else {
                lowest(&sum.atoms, z)
            };
            // A leaf is no output of an adder.
            let gate = |g: &(Guess, Coef)| self.adders.logic.cone.is_gate(g.0.1.node());
            let Some((fact, c)) = guess.filter(gate) else {
                return (z as usize, extra);
            };
            let k = self.extra.iter().position(|f| *f == fact);
            let k = k.unwrap_or_else(|| {
                self.extra.push(fact);
                self.extra.len() - 1
            });
            let k = u32::try_from(k).unwrap_or(u32::MAX);
            if self.bad.contains(&(EXTRA, k)) {
                return (z as usize, extra);
            }
            let (output, out, of) = fact;
            let times = if out.is_compl() { c.wrapping_neg() } else { c };
            self.rewrites = self.rewrites.saturating_sub(1);
            sum.adder(output, out, of, times);
            extra.push((k, times));
        }
    }

    /// The adders of both sides with the multiples that are left when the two are subtracted, in
    /// the order of the nodes of each side.
    fn net(&self, s: &Solved) -> Vec<Net> {
        type Key = (Output, Lit, [Lit; 3]);
        let mut all: BTreeMap<Key, Net> = BTreeMap::new();
        let mut at = 0;
        for (side, used) in s.used.iter().enumerate() {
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
                        adder: Adder {
                            output: fact.output,
                            out: fact.out,
                            of: fact.of,
                            gate: fact.gate,
                            times,
                        },
                    });
            }
        }
        let mut out: Vec<Net> = all.into_values().collect();
        out.retain(|n| n.adder.times != Coef::ZERO);
        out.sort_unstable_by_key(|n| n.at);
        out.extend(s.extra.iter().map(|&(k, times)| {
            let (output, out, of) = self.extra[k as usize];
            Net {
                at,
                side: EXTRA,
                k,
                adder: Adder {
                    output,
                    out,
                    of,
                    gate: out.node(),
                    times,
                },
            }
        }));
        out
    }

    // ------------------------------------------------------------------ the adders

    /// Asks the solver whether each adder is one. One that is not, or that the budget leaves open,
    /// is refused from here on, and the lowest bit that uses such a one is given; `None` when all
    /// are adders. A later list is proved again as a
    /// whole: an answer can rest on a carry of this list that the later one does not have.
    ///
    /// The inputs of the adders, the rows, are free variables first: the logic of an adder that a
    /// circuit has as such ends at them, and the call is small. An adder that needs what is below
    /// its rows is asked again over the leaves of the logic.
    fn prove_adders(&mut self, adders: &[Net]) -> Result<Option<usize>, ProveError> {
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
        self.bad
            .extend(open.iter().map(|&i| (adders[i].side, adders[i].k)));
        let weight = |&i: &usize| adders[i].adder.times.trailing_zeros() as usize;
        Ok(open.iter().map(weight).min())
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
        let gate = self.gate(a.adder.gate);
        let inv = self.logic.to[a.adder.gate as usize].is_compl() ^ a.adder.out.is_compl();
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
        sum.adder(a.output, a.out, a.of, a.times);
    }
    zero_modulo(logic, &sum.atoms, w, &mut { CHECK_TERMS }) == w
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
        let words = adders.words(true);
        let (mut solver, job) = (BatSolver::new(), Job::default());
        f(&mut Block::new(&adders, &mut solver, &job), &words[0].bits)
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
            let proof = with_block(&logic, |b, bits| b.prove(bits).unwrap());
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
            b.prove(bits).unwrap()
        });
        // A word this short is a polynomial that needs no adder.
        assert!(proof.is_none_or(|p| p.adders.is_empty()));
    }

    /// A word that ends at a carry inside a chain is proved with its top bit, and never when that
    /// carry is wrong, under whichever assignment.
    #[test]
    fn a_carry_inside_a_word_is_proved_as_its_top_bit() {
        for wrong in [None, Some(3), Some(7)] {
            let (c, goals) = adders(wrong);
            let logic = logic(&c, &goals);
            let adders = Adders::new(&logic, (1, &[]), &|_| 0).unwrap();
            let inner = adders.words(true).swap_remove(0).inner;
            assert!(inner.len() + 4 >= N, "{}", inner.len());
            let v = rare(&logic);
            let value = |l: Lit| v[l.node() as usize] ^ l.is_compl();
            let mut refused = 0;
            for bits in &inner {
                let (mut solver, job) = (BatSolver::new(), Job::default());
                let proof = Block::new(&adders, &mut solver, &job).prove(bits).unwrap();
                let whole = proof.is_some_and(|p| p.bits.len() == bits.len());
                let right = bits.iter().all(|[a, b]| value(*a) == value(*b));
                assert_eq!(whole, right, "{wrong:?}: {bits:?}");
                refused += usize::from(!whole);
            }
            assert_eq!(refused > 0, wrong.is_some());
        }
    }

    /// The words of two adders whose sums are merged, and so are the gates with the same fanins. The
    /// carries inside are not, and the last one only with `top`.
    fn merged_sums(carries: bool, top: bool) -> Vec<crate::adders::Chain> {
        let (c, goals) = adders(None);
        let gate = |n: u32| (c.is_xor(n), c.fanins(n));
        // The carry out is the last gate of the first side.
        let first = goals[N][0].node() + 1;
        let merged = if top { N + 1 } else { N };
        let to = |l: Lit| {
            let of = goals[..merged].iter().find(|[_, b]| b.node() == l.node());
            let same = (1..first).find(|&n| {
                l.node() >= first
                    && c.is_gate(n)
                    && c.is_gate(l.node())
                    && gate(n) == gate(l.node())
            });
            let same = same.map(|n| Lit::new(n, l.is_compl()));
            let of = of.map(|[a, b]| a.flip(l.is_compl() != b.is_compl()));
            of.or(same).unwrap_or(l)
        };
        let roots = goals.iter().flatten().map(|l| l.node());
        let logic = Logic::new(&c, &vec![true; c.len()], to, roots);
        let adders = Adders::new(&logic, (1, &[]), &|_| 0).unwrap();
        adders.words(carries)
    }

    /// A chain without an open bit is no word, but one with open carries inside is for a caller that
    /// asks for those, and one with an open carry out always is.
    #[test]
    fn a_chain_with_an_open_carry_alone_is_a_word() {
        assert_eq!(merged_sums(false, true).len(), 0);
        assert!(
            merged_sums(true, true)
                .iter()
                .any(|w| w.inner.len() + 4 >= N)
        );
        let words = merged_sums(false, false);
        assert!(
            words
                .iter()
                .any(|w| w.bits.last().is_some_and(|[a, b]| a != b))
        );
    }

    /// `x + y` where one bit of `x` is an XOR, which the second side has in gates that no cut of
    /// three nodes sees, or its complement. With `wrong` that bit is complemented under [`RARE`].
    fn hidden(wrong: bool, compl: bool) -> (Cone, Vec<[Lit; 2]>) {
        const AT: usize = 5;
        let mut c = Cone::new(LEAVES, 0);
        let l: Vec<Lit> = (0..LEAVES).map(|i| c.leaf(i).unwrap()).collect();
        let mut sums = Vec::new();
        for side in 0..2 {
            let (mut k, mut sum) = (Lit::FALSE, Vec::new());
            let bit = if side == 0 {
                c.xor(l[AT], l[0]).unwrap()
            } else {
                c.second_side();
                let (p, q, t) = (l[AT], l[0], l[1]);
                // The two products of the XOR, or those of its complement, each over both values of
                // a third leaf.
                let mut none = Lit::TRUE;
                for (p, q) in [(p, !q), (!p, q)] {
                    for t in [t, !t] {
                        let m = c.and(q.flip(compl), t).unwrap();
                        let m = c.and(p, m).unwrap();
                        none = c.and(none, !m).unwrap();
                    }
                }
                let all = (0..l.len()).fold(Lit::TRUE, |m, j| {
                    c.and(m, l[j].flip(RARE >> j & 1 == 0)).unwrap()
                });
                let bit = none.flip(!compl);
                if wrong { c.xor(bit, all).unwrap() } else { bit }
            };
            for i in 0..N {
                let (a, b) = (if i == AT { bit } else { l[i] }, l[N + i]);
                let p = c.xor(a, b).unwrap();
                sum.push(c.xor(p, k).unwrap());
                let (g, t) = (c.and(a, b).unwrap(), c.and(p, k).unwrap());
                k = !c.and(!g, !t).unwrap();
            }
            sum.push(k);
            sums.push(sum);
        }
        let pairs = sums[0].iter().zip(&sums[1]).map(|(&a, &b)| [a, b]);
        let pairs = pairs.collect();
        (c, pairs)
    }

    #[test]
    fn a_sum_that_no_gate_shows_is_taken_from_the_difference() {
        let mut signs = [false; 2];
        for compl in [false, true] {
            let (c, goals) = hidden(false, compl);
            let l = logic(&c, &goals);
            let (proof, extra) = with_block(&l, |b, bits| {
                (b.prove(bits).unwrap().unwrap(), b.extra.clone())
            });
            assert_eq!(proof.bits.len(), N + 1);
            let of = |g: &&Guess| {
                let mut all = proof.adders.iter();
                all.any(|a| (a.output, a.out, a.of) == **g)
            };
            let used = extra.iter().find(of);
            signs[usize::from(used.unwrap().1.is_compl())] = true;
        }
        assert_eq!(signs, [true; 2], "the output and its complement");
        // The same guess where it is wrong under one assignment: nothing from that bit on.
        let (c, goals) = hidden(true, false);
        let l = logic(&c, &goals);
        let proof = with_block(&l, |b, bits| b.prove(bits).unwrap());
        let v = rare(&l);
        let value = |l: Lit| v[l.node() as usize] ^ l.is_compl();
        for [a, b] in proof.into_iter().flat_map(|p| p.bits) {
            assert_eq!(value(a), value(b));
        }
    }

    /// A list with one entry that is no adder, whichever output it is about and wherever it is.
    #[test]
    fn an_entry_that_is_no_adder_is_refused() {
        let (c, goals) = adders(None);
        let logic = logic(&c, &goals);
        for at in 0..24 {
            with_block(&logic, |b, bits| {
                let s = b.solve(bits).unwrap();
                let mut list = b.net(&s);
                assert_eq!(b.prove_adders(&list).unwrap(), None);
                let at = at % list.len();
                list[at].adder.out = !list[at].adder.out;
                assert!(b.prove_adders(&list).unwrap().is_some());
                let refused = (list[at].side, list[at].k);
                assert!(b.bad.contains(&refused));
            });
        }
    }

    /// Without adders a word is an expansion of all its logic. The whole word has more terms than are
    /// allowed here, and a shorter one has not.
    #[test]
    fn a_word_is_right_as_far_as_its_expansion_goes() {
        let (c, goals) = adders(None);
        let logic = logic(&c, &goals);
        with_block(&logic, |b, bits| {
            let facts = |s: usize| {
                (0..)
                    .take(b.adders.sides[s].facts.len())
                    .map(move |k| (s, k))
            };
            let guesses = (0..1000).map(|k| (EXTRA, k));
            b.bad = facts(0).chain(facts(1)).chain(guesses).collect();
            b.call_terms = 1000;
            let whole = b.solve(bits).unwrap().right;
            let right = b.longer(bits, MIN_RIGHT).unwrap();
            assert!(whole < right && right < bits.len(), "{whole} {right}");
            b.call_terms = 10_000;
            assert_eq!(b.longer(bits, MIN_RIGHT).unwrap(), bits.len());
        });
    }

    #[test]
    fn a_list_that_is_not_the_difference_is_refused() {
        let (c, goals) = adders(None);
        let logic = logic(&c, &goals);
        let proof = with_block(&logic, |b, bits| b.prove(bits).unwrap());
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
