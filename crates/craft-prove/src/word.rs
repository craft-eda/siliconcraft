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
use std::sync::OnceLock;

use craft_kernel::Job;
use craft_sat::{Budget, SatResult, SatSolver};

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

/// The terms of a small difference, and the conflicts of a call about a node and a carry of it.
const SMALL_REST: usize = 12;
const SMALL_CONFLICTS: u64 = 200;

/// The last bits of a word that are read as sums, whatever carry they agree with.
const TOPS: u32 = 4;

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

/// Puts the majority of `x`, `y` and `z` in place of its two halves, `x y` and `z (x ^ y)`: two half adders
/// give those where a full adder gives the majority.
fn whole_majorities(logic: &Logic, form: &mut Form<Atom>) {
    let mut found = Vec::new();
    for (atom, c) in form.terms() {
        let Atom::Product(p, q) = *atom else { continue };
        for (z, s) in [(p, q), (q, p)] {
            if !logic.cone.is_gate(s) || !logic.cone.is_xor(s) {
                continue;
            }
            let [x, y] = logic.cone.fanins(s).map(|l| logic.canon(l));
            // `z (x ^ z)` and `x z` are `z`, which is no majority of three.
            let three = x.node() != z && y.node() != z;
            if x.is_compl() || y.is_compl() || !three {
                continue;
            }
            let half = Atom::Product(x.node().min(y.node()), x.node().max(y.node()));
            if form.coefficient(&half) == c {
                found.push((atom.clone(), half, inputs([x, y, Lit::new(z, false)]), c));
                break;
            }
        }
    }
    for (a, b, k, c) in found {
        if form.coefficient(&a) == c && form.coefficient(&b) == c {
            form.take(&a);
            form.take(&b);
            form.add(Atom::Majority(k), c);
        }
    }
}

fn add_to(used: &mut Used, k: u32, c: Coef) {
    let e = used.entry(k).or_insert(Coef::ZERO);
    *e = e.wrapping_add(c);
}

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

/// The logic that the proof of a word is about, where every node is read through all merges.
///
/// The search can work on another logic, in which nodes stay apart that are merged here
/// ([`crate::shared`], `apart`): a merge can put the carry of an adder and one of its inputs, or two
/// bits of a word, in one node, and then no adder shows what the node was in each place. A sum that
/// is 0 for the nodes apart is 0 when some of them are one, so what the search finds is read here.
pub(crate) struct Reading<'a> {
    logic: &'a Logic,
    /// Per node of the logic of the search, its node here; `None` for one logic.
    at: Option<Vec<u32>>,
    /// Per product of two nodes, the first gate that is it. Made when a word asks for it, once for all.
    products: OnceLock<BTreeMap<[u32; 2], u32>>,
}

impl<'a> Reading<'a> {
    /// The logic of the search is the one of the proof.
    pub(crate) fn same(logic: &'a Logic) -> Reading<'a> {
        Reading {
            logic,
            at: None,
            products: OnceLock::new(),
        }
    }

    /// `logic` has every node of `search`.
    pub(crate) fn of(logic: &'a Logic, search: &Logic) -> Reading<'a> {
        let at = |n: &u32| u32::try_from(logic.from.partition_point(|m| m < n)).unwrap_or(u32::MAX);
        Reading {
            logic,
            at: Some(search.from.iter().map(at).collect()),
            products: OnceLock::new(),
        }
    }

    /// The gate that is the product of nodes `x` and `y`, `x` the lower one.
    pub(crate) fn product(&self, x: u32, y: u32) -> Option<u32> {
        let cone = &self.logic.cone;
        let all = self.products.get_or_init(|| {
            let mut all = BTreeMap::new();
            for n in (1..cone.end()).filter(|&n| cone.is_gate(n) && !cone.is_xor(n)) {
                let [x, y] = cone.fanins(n).map(|l| self.logic.canon(l));
                if self.logic.to[n as usize].node() == n && !x.is_compl() && !y.is_compl() {
                    let key = [x.node().min(y.node()), x.node().max(y.node())];
                    all.entry(key).or_insert(n);
                }
            }
            all
        });
        all.get(&[x, y]).copied()
    }

    fn node(&self, n: u32) -> u32 {
        self.at.as_ref().map_or(n, |at| at[n as usize])
    }

    /// What literal `l` of the search stands for.
    pub(crate) fn lit(&self, l: Lit) -> Lit {
        match &self.at {
            Some(_) => self
                .logic
                .canon(Lit::new(self.node(l.node()), l.is_compl())),
            None => l,
        }
    }

    /// The form of the search in the nodes of the proof.
    fn form(&self, of: Form<Atom>, w: u32) -> Form<Atom> {
        if self.at.is_none() {
            return of;
        }
        let mut sum = Sum::new(self.logic, None, w);
        sum.atoms.add_constant(of.constant());
        let read = |n: u32| self.lit(Lit::new(n, false));
        for (atom, c) in of.terms() {
            match *atom {
                Atom::Node(n) => sum.lit(read(n), c),
                Atom::Product(x, y) => sum.majority([Lit::FALSE, read(x), read(y)], c),
                Atom::Majority(k) => sum.majority(k.map(read), c),
            }
        }
        sum.atoms
    }
}

/// The proof of one word.
pub(crate) struct Block<'a, 's> {
    adders: &'a Adders<'a>,
    read: &'a Reading<'a>,
    solver: &'s mut dyn SatSolver,
    job: &'s Job,
    /// The facts that were refused, by side.
    bad: BTreeSet<(usize, u32)>,
    /// The adders that a difference of the two forms asked for; their side in `bad` is [`EXTRA`].
    extra: Vec<Guess>,
    /// The conflicts of a call about an adder over its rows, and over the leaves of the logic.
    calls: [u64; 2],
    /// The outputs and inputs that were tried as a carry and are none ([`Block::node_of_a_carry`]).
    no_carry: BTreeSet<(Lit, [Lit; 3])>,
    /// The last columns in which a sum needs no carry that is known.
    last: u32,
    /// Inputs that show that an adder is none: leaves of the logic of the proof with their values.
    cex: Vec<Vec<(u32, bool)>>,
    rewrites: usize,
    /// The terms of polynomials that may still be made, and those of one expansion.
    terms: usize,
    call_terms: usize,
}

impl<'a, 's> Block<'a, 's> {
    pub(crate) fn new(
        adders: &'a Adders<'a>,
        read: &'a Reading<'a>,
        solver: &'s mut dyn SatSolver,
        job: &'s Job,
    ) -> Block<'a, 's> {
        let most = LEAST_WORK + NODE_WORK * adders.logic.cone.len();
        Block {
            adders,
            read,
            solver,
            job,
            bad: BTreeSet::new(),
            extra: Vec::new(),
            calls: [ROW_CONFLICTS, INPUT_CONFLICTS],
            no_carry: BTreeSet::new(),
            last: TOPS,
            cex: Vec::new(),
            rewrites: BLOCK_REWRITES.min(most),
            terms: BLOCK_TERMS.min(most),
            call_terms: BLOCK_TERMS.min(most) / 8,
        }
    }

    /// The inputs that refuted an adder, as one word of 64 patterns: nodes of the logic of the proof with
    /// their values. The next search for adders does not take the refuted ones for right then. A pattern
    /// that is left over is one of these inputs with an eighth of them changed.
    pub(crate) fn patterns(&self) -> Option<Vec<(u32, u64)>> {
        if self.cex.is_empty() {
            return None;
        }
        let mut word: BTreeMap<u32, u64> = BTreeMap::new();
        for i in 0..64 {
            let few = |n: u32| {
                craft_sim::mix(u64::from(n) << 8 | i as u64).is_multiple_of(8)
                    && i >= self.cex.len()
            };
            for &(n, x) in &self.cex[i % self.cex.len()] {
                *word.entry(n).or_default() |= u64::from(x != few(n)) << i;
            }
        }
        Some(word.into_iter().collect())
    }

    /// The word `bits` of the first side as the sum that its adders leave.
    pub(crate) fn leaves(&mut self, bits: &[Lit]) -> Form<Atom> {
        let bits: Vec<[Lit; 2]> = bits.iter().map(|&l| [l, l]).collect();
        self.rewrite(0, &bits).0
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
        let open = |[x, y]: &[Lit; 2]| self.read.lit(*x) != self.read.lit(*y);
        let Some(first) = bits.iter().position(open) else {
            return Ok(None);
        };
        // A sum without a carry is a guess that makes other words wrong: it is taken only for what is not proved
        // without it.
        let mut out: Option<WordProof> = None;
        let mut end = first;
        for last in [1, TOPS] {
            self.last = last;
            let best = self.longest(bits, first)?;
            if best.end > end {
                let start = best.start;
                let proof = self.prove_part(&bits[best])?;
                let to = proof.as_ref().map_or(0, |p| start + p.bits.len());
                if to > end {
                    (out, end) = (proof, to);
                }
            }
            if end == bits.len() {
                break;
            }
        }
        if out.is_some() {
            return Ok(out);
        }
        // An adder that is none on a few inputs only can be what makes the word look wrong. The inputs that
        // refute it are patterns of the next search ([`Block::patterns`]).
        let near = &bits[..(first + 1).max(MIN_RIGHT).min(bits.len())];
        let s = self.solve(near)?;
        if !self.spent() {
            self.prove_net(&s)?;
        }
        Ok(None)
    }

    /// The longest part of `bits` that is right by the adders that are not refused. The first bit that is
    /// not merged is at `first`.
    fn longest(
        &mut self,
        bits: &[[Lit; 2]],
        first: usize,
    ) -> Result<std::ops::Range<usize>, ProveError> {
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
        Ok(best)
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
    fn prove_part(&mut self, bits: &[[Lit; 2]]) -> Result<Option<WordProof>, ProveError> {
        let mut own = bits.to_vec();
        // The bits below the weight of every adder that the last attempt refused.
        let mut below = 0;
        let mut dropped = 0;
        for _ in 0..ATTEMPTS {
            let bits = &own[..];
            if self.spent()
                || bits.len() < MIN_RIGHT
                || bits
                    .iter()
                    .all(|&[x, y]| self.read.lit(x) == self.read.lit(y))
            {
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
                    own.pop();
                } else {
                    own.truncate(next);
                    below = 0;
                }
                continue;
            }
            let (adders, refused) = self.prove_net(&s)?;
            if let Some(weight) = refused {
                below = weight.min(bits.len() - 1);
                self.other_bits(&mut own);
                continue;
            }
            let proof = WordProof {
                after: 0,
                bits: bits.iter().map(|b| b.map(|l| self.read.lit(l))).collect(),
                adders: adders.iter().map(|a| a.adder).collect(),
            };
            return Ok(holds(self.read.logic, &proof).then_some(proof));
        }
        Ok(None)
    }

    /// Puts other nodes in place of the bits whose adder was refused: gates with the same values that are
    /// the same output of the same inputs. A fast carry is made in stages, and near the top bit the first
    /// ones can agree with the last by the range of the word. Only the last one is an adder by itself.
    fn other_bits(&self, bits: &mut [[Lit; 2]]) {
        for b in bits {
            for (side, l) in b.iter_mut().enumerate() {
                let found = &self.adders.sides[side];
                let fact = |k: &u32| &found.facts[*k as usize];
                let is_bad = |k: &&u32| self.bad.contains(&(side, **k));
                let own = [&found.carries, &found.sums].map(|m| m.get(&l.node()));
                let Some(old) = own.into_iter().flatten().flatten().find(is_bad).map(fact) else {
                    continue;
                };
                let same = match old.output {
                    Output::Sum => found.sums_of(inputs(old.of)),
                    Output::Carry => found.carries_of(inputs(old.of)),
                };
                let mut others = same.iter().filter(|k| !is_bad(k)).map(fact);
                if let Some(new) = others.find(|f| f.of == old.of && f.out.node() != l.node()) {
                    *l = new.out.flip(l.is_compl() != old.out.is_compl());
                }
            }
        }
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
        let top = bits
            .iter()
            .rev()
            .take(TOPS as usize)
            .map(|b| b[side].node());
        let top: Vec<u32> = top.collect();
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
                let Some(k) = self.choose(side, &sum, (n, c, top.contains(&n)), &learnt) else {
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
                add_to(&mut used, k, c);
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

    /// The fact by which `c` times node `n` is rewritten, or `None` for an atom. `is_top` says that it
    /// is one of the last bits of the word.
    fn choose(
        &self,
        side: usize,
        sum: &Sum<'_>,
        (n, c, is_top): (u32, Coef, bool),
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
        // Two adders of one node can read two stages of a third one that agree. The last stage is a sum.
        let sums = |k: &u32| {
            let of = fact(*k).of.into_iter();
            of.filter(|l| found.sums.contains_key(&l.node())).count()
        };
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
        // The last bits of a word are sums. Those of a signed product agree with each other and with
        // carries too, by the range of the word.
        // No gate needs to have the carry of a sum near the end of the word: the last column has none, and by
        // the range of the word the ones before it can do without.
        let top = sum.atoms.reduce(c.wrapping_shl(self.last)) == Coef::ZERO;
        if carries.is_empty() || !waits.is_empty() || (is_top && !own.is_empty()) {
            let known = |k: &u32| {
                let all = found.carries_of(key(*k)).iter();
                all.copied().any(|c| !self.bad.contains(&(side, c)))
            };
            let exact = waits.iter().find(|&&k| twice(there(k), two));
            return exact
                .or(waits.first())
                .or_else(|| {
                    own.iter()
                        .rev()
                        .filter(|k| known(k))
                        .max_by_key(|k| sums(k))
                })
                .or(if top || is_top { own.last() } else { None })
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
        let out = self.compare(bits)?;
        // The job is charged for the search too, and can stop it here.
        let done = (before - self.rewrites - self.terms).div_ceil(UNIT);
        self.job.charge(u64::try_from(done).unwrap_or(u64::MAX))?;
        Ok(out)
    }

    /// [`Block::solve`] without the account.
    fn compare(&mut self, bits: &[[Lit; 2]]) -> Result<Solved, ProveError> {
        let w = u32::try_from(bits.len()).unwrap_or(Coef::BITS);
        let (mut rest, a) = self.rewrite(0, bits);
        let logic = self.read.logic;
        let (other, b) = self.rewrite(1, bits);
        rest.add_constant(other.constant().wrapping_neg());
        for (atom, c) in other.terms() {
            rest.add(atom.clone(), c.wrapping_neg());
        }
        let rest = self.read.form(rest, w);
        let mut out = Solved {
            right: rest.trailing_zeros().min(w) as usize,
            used: [a, b],
            extra: Vec::new(),
        };
        if out.right == bits.len() || self.rewrites == 0 {
            return Ok(out);
        }
        let (closed, extra) = self.close(&rest, w)?;
        if closed == bits.len() {
            out.right = closed;
            out.extra = extra;
            return Ok(out);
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
        Ok(out)
    }

    /// Makes the lowest bits of a difference 0 with adders that the two sides did not show: where the
    /// lowest bit is the sum of at most three nodes, the last of them is the XOR of the others; and
    /// where it is that of a node and a majority, the node is the carry. Gives the number of low
    /// bits that are 0 then, and the adders with their multiples.
    ///
    /// Each adder is a guess, as those of the two sides are: the solver decides.
    fn close(
        &mut self,
        rest: &Form<Atom>,
        w: u32,
    ) -> Result<(usize, Vec<(u32, Coef)>), ProveError> {
        let mut sum = Sum::new(self.read.logic, None, w);
        sum.atoms = rest.clone();
        whole_majorities(self.read.logic, &mut sum.atoms);
        let mut extra = Vec::new();
        loop {
            let z = sum.atoms.trailing_zeros().min(w);
            let guess = if z == w || sum.atoms.len() > CLOSE_TERMS || self.rewrites == 0 {
                None
            } else {
                match lowest(&sum.atoms, z) {
                    None => self.node_of_a_carry(&sum.atoms, z)?,
                    found => found,
                }
            };
            // A leaf is no output of an adder.
            let gate = |g: &(Guess, Coef)| self.read.logic.cone.is_gate(g.0.1.node());
            let Some((fact, c)) = guess.filter(gate) else {
                return Ok((z as usize, extra));
            };
            let k = self.extra.iter().position(|f| *f == fact);
            let k = k.unwrap_or_else(|| {
                self.extra.push(fact);
                self.extra.len() - 1
            });
            let k = u32::try_from(k).unwrap_or(u32::MAX);
            if self.bad.contains(&(EXTRA, k)) {
                return Ok((z as usize, extra));
            }
            let (output, out, of) = fact;
            let times = if out.is_compl() { c.wrapping_neg() } else { c };
            self.rewrites = self.rewrites.saturating_sub(1);
            sum.adder(output, out, of, times);
            extra.push((k, times));
        }
    }

    /// A node or a product of the lowest bit of a small difference that is a carry there too, with its multiple.
    /// By the range of a word a carry can be one of its own inputs, or a bit of a sign row, which is a product.
    /// The solver is asked with few conflicts.
    fn node_of_a_carry(
        &mut self,
        form: &Form<Atom>,
        z: u32,
    ) -> Result<Option<(Guess, Coef)>, ProveError> {
        if form.len() > SMALL_REST {
            return Ok(None);
        }
        let low: Vec<(Atom, Coef)> = (form.terms())
            .filter(|(_, c)| c.trailing_zeros() == z)
            .map(|(a, c)| (a.clone(), c))
            .collect();
        for (a, c) in &low {
            let n = match *a {
                Atom::Node(n) if self.read.logic.cone.is_gate(n) => Some(n),
                Atom::Product(x, y) => self.read.product(x, y),
                _ => None,
            };
            let Some(n) = n else { continue };
            for (b, _) in low.iter().filter(|(b, _)| b != a) {
                let of = match *b {
                    Atom::Node(_) => continue,
                    Atom::Product(x, y) => [0, x, y],
                    Atom::Majority(k) => k,
                };
                let of = of.map(|k| Lit::new(k, false));
                for compl in [false, true] {
                    let out = Lit::new(n, compl);
                    let known = self.bad.iter().any(|(s, k)| {
                        *s == EXTRA && self.extra[*k as usize] == (Output::Carry, out, of)
                    });
                    if known || self.no_carry.contains(&(out, of)) {
                        continue;
                    }
                    let one = Net {
                        at: 0,
                        side: EXTRA,
                        k: 0,
                        adder: Adder {
                            output: Output::Carry,
                            out,
                            of,
                            gate: n,
                            times: *c,
                        },
                    };
                    // A trial of a pair is no adder of the word: what refutes it is no pattern.
                    let shown = self.cex.len();
                    let open = self.ask(&[one], None, vec![0], SMALL_CONFLICTS)?;
                    self.cex.truncate(shown);
                    if open.is_empty() {
                        return Ok(Some(((Output::Carry, out, of), *c)));
                    }
                    self.no_carry.insert((out, of));
                }
            }
        }
        Ok(None)
    }

    /// The adders of `s` for the proof, and the lowest bit with one that is refused.
    ///
    /// The equations that both sides have cancel. A fast carry can still need one of these to be shown:
    /// it reads the carries far below it, and the two sides share the logic between. So when an adder is
    /// left open over its rows, the carries that cancel are in the list too, with the multiple 0.
    fn prove_net(&mut self, s: &Solved) -> Result<(Vec<Net>, Option<usize>), ProveError> {
        let few = self.net(s, false);
        if self.over_rows(&few)?.is_empty() {
            return Ok((few, None));
        }
        let all = self.net(s, true);
        let refused = self.prove_adders(&all)?;
        Ok((all, refused))
    }

    /// The adders of both sides with the multiples that are left when the two are subtracted, in
    /// the order of the nodes of each side; with `zeros` the carries too that have none left.
    fn net(&self, s: &Solved, zeros: bool) -> Vec<Net> {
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
                let (out, of) = (self.read.lit(fact.out), fact.of.map(|l| self.read.lit(l)));
                let e = all.entry((fact.output, out, of));
                e.and_modify(|n| n.adder.times = n.adder.times.wrapping_add(times))
                    .or_insert(Net {
                        at,
                        side,
                        k,
                        adder: Adder {
                            output: fact.output,
                            out,
                            of,
                            gate: self.read.node(fact.gate),
                            times,
                        },
                    });
            }
        }
        let mut out: Vec<Net> = all.into_values().collect();
        out.retain(|n| n.adder.times != Coef::ZERO || zeros && n.adder.output == Output::Carry);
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
        let open = self.over_rows(adders)?;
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

    /// The positions of `adders` that are not proved over free rows.
    fn over_rows(&mut self, adders: &[Net]) -> Result<Vec<usize>, ProveError> {
        let rows: BTreeSet<u32> = adders
            .iter()
            .flat_map(|a| a.adder.of)
            .map(Lit::node)
            .collect();
        let all = (0..adders.len()).collect();
        self.ask(adders, Some(&rows), all, self.calls[0])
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
        let mut over = Over::new(self.read.logic, rows);
        let claims: Vec<[Lit; 2]> = adders.iter().map(|a| over.claim(a)).collect();
        self.rewrites = self.rewrites.saturating_sub(over.cone.len());
        if over.full {
            return Ok(ask);
        }
        let leaves = std::mem::take(&mut over.nodes);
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
                SatResult::Sat(model) => {
                    if rows.is_none() && self.cex.len() < 64 {
                        let x = m.assignment(&model);
                        self.cex
                            .push(leaves.iter().copied().zip(x.iter()).collect());
                    }
                    open.push(i);
                }
                SatResult::Exhausted => open.push(i),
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
    /// Per leaf of `cone` the node of `logic`.
    nodes: Vec<u32>,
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
            nodes: Vec::new(),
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
            let l = self
                .cone
                .leaf(u32::try_from(self.nodes.len()).unwrap_or(u32::MAX));
            let l = self.made(l);
            self.nodes.push(n);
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
pub(crate) fn holds(logic: &Logic, proof: &WordProof) -> bool {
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

    use craft_sat::BatSolver;

    use super::*;
    use crate::shared::Carries;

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
        let words = adders.words(Carries::All);
        let (mut solver, job) = (BatSolver::new(), Job::default());
        let read = Reading::same(logic);
        f(
            &mut Block::new(&adders, &read, &mut solver, &job),
            &words[0].bits,
        )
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
            let inner = adders.words(Carries::All).swap_remove(0).inner;
            assert!(inner.len() + 4 >= N, "{}", inner.len());
            let v = rare(&logic);
            let value = |l: Lit| v[l.node() as usize] ^ l.is_compl();
            let mut refused = 0;
            for bits in &inner {
                let (mut solver, job) = (BatSolver::new(), Job::default());
                let read = Reading::same(&logic);
                let proof = Block::new(&adders, &read, &mut solver, &job)
                    .prove(bits)
                    .unwrap();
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
    fn merged_sums(carries: Carries, top: bool) -> Vec<crate::adders::Chain> {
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
        assert_eq!(merged_sums(Carries::None, true).len(), 0);
        assert_eq!(merged_sums(Carries::Read, true).len(), 0);
        assert!(
            merged_sums(Carries::All, true)
                .iter()
                .any(|w| w.inner.len() + 4 >= N)
        );
        let words = merged_sums(Carries::None, false);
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

    /// `x + y` where a bit of `x` near the top is the XOR of three leaves. The first side has it as two gates,
    /// the second in gates that no cut of three nodes sees, and the two are merged. Read as a sum on the first
    /// side only, the bit makes a right word wrong; without a carry it is read so only as the second choice.
    #[test]
    fn a_word_is_read_without_sums_that_have_no_carry_first() {
        const AT: usize = N - 2;
        let mut c = Cone::new(LEAVES, 0);
        let l: Vec<Lit> = (0..LEAVES).map(|i| c.leaf(i).unwrap()).collect();
        let (mut goals, mut hard) = (Vec::new(), [Lit::FALSE; 2]);
        for (side, hard) in hard.iter_mut().enumerate() {
            *hard = if side == 0 {
                let p = c.xor(l[AT], l[0]).unwrap();
                c.xor(p, l[1]).unwrap()
            } else {
                c.second_side();
                // The minterms of the XOR, each over both values of a fourth leaf.
                (0..16u32)
                    .filter(|m| (m & 7).count_ones() % 2 == 1)
                    .fold(Lit::TRUE, |none, m| {
                        let of = [l[AT], l[0], l[1], l[2]].into_iter().enumerate();
                        let m = of.fold(Lit::TRUE, |a, (i, x)| {
                            c.and(a, x.flip(m >> i & 1 == 0)).unwrap()
                        });
                        c.and(none, !m).unwrap()
                    })
            };
            let (mut k, mut sum) = (Lit::FALSE, Vec::new());
            for i in 0..N {
                let x = if i == AT { hard.flip(side == 1) } else { l[i] };
                let p = c.xor(x, l[N + i]).unwrap();
                sum.push(c.xor(p, k).unwrap());
                let (g, t) = (c.and(x, l[N + i]).unwrap(), c.and(p, k).unwrap());
                k = !c.and(!g, !t).unwrap();
            }
            sum.push(k);
            goals.push(sum);
        }
        let merged = |l: Lit| {
            let is_hard = l.node() == hard[1].node();
            if is_hard {
                hard[0].flip(!l.is_compl())
            } else {
                l
            }
        };
        let roots = goals.iter().flatten().map(|l| l.node());
        let logic = Logic::new(&c, &vec![true; c.len()], merged, roots);
        let right = |last| {
            with_block(&logic, |b, bits| {
                b.last = last;
                // As in a wide word: the difference is too large for an expansion.
                b.call_terms = 1;
                (b.solve(bits).unwrap().right, bits.len())
            })
        };
        let (n, w) = right(TOPS);
        assert!(n < w, "the sum on one side: {n} of {w}");
        assert_eq!(right(1), (w, w));
        let proof = with_block(&logic, |b, bits| {
            b.call_terms = 1;
            b.prove(bits).unwrap().unwrap()
        });
        assert_eq!(proof.bits.len(), w);
    }

    /// A list with one entry that is no adder, whichever output it is about and wherever it is.
    #[test]
    fn an_entry_that_is_no_adder_is_refused() {
        let (c, goals) = adders(None);
        let logic = logic(&c, &goals);
        for at in 0..24 {
            with_block(&logic, |b, bits| {
                let s = b.solve(bits).unwrap();
                let mut list = b.net(&s, false);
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

    /// The carry out has two gates: one is the carry, and a later one differs from it under [`RARE`]. The
    /// word takes the later one, which the solver refuses, and then the other one.
    #[test]
    fn a_bit_whose_adder_is_refused_gets_another_gate() {
        let (mut c, mut goals) = adders(None);
        let [_, k] = goals[N];
        let all = (0..LEAVES).fold(Lit::TRUE, |m, j| {
            let l = Lit::new(c.leaf_nodes()[j as usize], RARE >> j & 1 == 0);
            c.and(m, l).unwrap()
        });
        // The carry is 1 under it.
        let wrong = c.and(k, !all).unwrap();
        goals.push([wrong, wrong]);
        let l = logic(&c, &goals);
        let at = |k: Lit| l.from.iter().position(|n| *n == k.node()).unwrap();
        with_block(&l, |b, bits| {
            let mut bits = bits.clone();
            bits[N][1] = Lit::new(u32::try_from(at(wrong)).unwrap(), wrong.is_compl());
            let proof = b.prove(&bits).unwrap().unwrap();
            assert_eq!(proof.bits.len(), N + 1);
            assert_eq!(proof.bits[N][1].node() as usize, at(k), "the carry");
        });
    }

    /// One side with the gates that `build` makes of `leaves` leaves; `zero` stands for 0. Gives the logic
    /// and the nodes in it of what `build` gives.
    fn one_side<const K: usize>(
        leaves: u32,
        build: impl Fn(&mut Cone, &[Lit]) -> ([Lit; K], Lit),
    ) -> (Logic, [Lit; K]) {
        let mut c = Cone::new(leaves, 0);
        let l: Vec<Lit> = (0..leaves).map(|i| c.leaf(i).unwrap()).collect();
        c.second_side();
        let (of, zero) = build(&mut c, &l);
        let canon = |l: Lit| {
            let is_zero = zero.node() != 0 && l.node() == zero.node();
            if is_zero {
                Lit::FALSE.flip(l.is_compl())
            } else {
                l
            }
        };
        let logic = Logic::new(&c, &vec![true; c.len()], canon, of.iter().map(|l| l.node()));
        let at = |l: Lit| {
            let n = logic.from.iter().position(|n| *n == l.node()).unwrap();
            Lit::new(u32::try_from(n).unwrap(), l.is_compl())
        };
        let of = of.map(at);
        (logic, of)
    }

    /// The form of the word `bits` of the second side.
    fn form_of(logic: &Logic, bits: &[Lit]) -> Form<Atom> {
        let adders = Adders::new(logic, (1, &[]), &|_| 0).unwrap();
        let (mut solver, job, read) = (BatSolver::new(), Job::default(), Reading::same(logic));
        let mut b = Block::new(&adders, &read, &mut solver, &job);
        let bits: Vec<[Lit; 2]> = bits.iter().map(|l| [Lit::FALSE, *l]).collect();
        b.rewrite(1, &bits).0
    }

    fn has(form: &Form<Atom>, is: impl Fn(&Atom) -> bool) -> bool {
        form.terms().any(|(a, _)| is(a))
    }

    /// `x ^ y ^ z` or its complement by minterms, as `last = stage & !never`, where `never` is
    /// `x & !y & !z`.
    fn stages(c: &mut Cone, [x, y, z]: [Lit; 3]) -> [Lit; 3] {
        let mut stage = Lit::TRUE;
        let mut never = Lit::FALSE;
        for m in 0..8u32 {
            let of = [x, y, z].into_iter().enumerate();
            let of = of.fold(Lit::TRUE, |a, (i, l)| {
                c.and(a, l.flip(m >> i & 1 == 0)).unwrap()
            });
            if m.count_ones() % 2 == 0 {
                continue;
            }
            if m == 1 {
                never = of;
            } else {
                stage = c.and(stage, !of).unwrap();
            }
        }
        [c.and(stage, !never).unwrap(), stage, never]
    }

    /// The last stage of a sum is one, also when what it adds to the stage before is 0 by a proof. And a
    /// sum over it is read over the last stage, not over the one before, which is no sum.
    #[test]
    fn the_last_stage_of_a_sum_is_read() {
        let (logic, [w, last, stage, _]) = one_side(5, |c, l| {
            let [last, stage, never] = {
                // `x & !y` is 0, so the stage before has the values of the last one.
                let x = c.and(l[0], l[1]).unwrap();
                stages(c, [x, l[0], l[2]])
            };
            let p = c.xor(last, l[3]).unwrap();
            // The carry of the sum: both adders have it.
            let (g, t) = (c.and(last, l[3]).unwrap(), c.and(p, l[4]).unwrap());
            let k = !c.and(!g, !t).unwrap();
            ([c.xor(p, l[4]).unwrap(), last, stage, k], never)
        });
        let found = &Adders::new(&logic, (1, &[]), &|_| 0).unwrap().sides[1];
        assert!(found.sums.contains_key(&last.node()));
        assert!(!found.sums.contains_key(&stage.node()));
        assert!(found.sums[&w.node()].len() > 1, "over both");
        let form = form_of(&logic, &[w]);
        let is = |a: &Atom| matches!(a, Atom::Node(n) if [last, stage].map(Lit::node).contains(n));
        assert!(!has(&form, is));
    }

    /// `x ^ y` has no carry gate. In the last columns of a word it is a sum all the same, and far below them
    /// it is not taken for one.
    #[test]
    fn a_sum_near_the_end_of_a_word_needs_no_carry() {
        let (logic, [w, s]) = one_side(3, |c, l| {
            let s = c.xor(l[0], l[1]).unwrap();
            ([c.xor(s, l[2]).unwrap(), s], Lit::FALSE)
        });
        let word = |n: usize| {
            let mut bits = vec![Lit::FALSE; n];
            bits[0] = c_leaf(&logic);
            bits[1] = w;
            form_of(&logic, &bits)
        };
        let is = |a: &Atom| matches!(a, Atom::Node(n) if *n == s.node() || *n == w.node());
        assert!(!has(&word(TOPS as usize), is));
        assert!(has(&word(4 * TOPS as usize), is));
    }

    fn c_leaf(logic: &Logic) -> Lit {
        Lit::new(logic.cone.leaf_nodes()[0], false)
    }

    /// Two nodes that are carries with themselves as an input: `x = M(x, y, z)` where `z` is 0 without `x`,
    /// and `y | z` with it. The solver finds which node goes with which carry; one of them is given as its
    /// two halves.
    #[test]
    fn a_node_can_be_a_carry_of_itself() {
        let (logic, [x, y, z, u, v, w, p]) = one_side(8, |c, l| {
            let mut of = |i: usize| {
                let x = c.and(l[i], !l[i + 1]).unwrap();
                let n = c.and(!l[i + 3], l[i + 2]).unwrap();
                (x, l[i + 2], c.and(x, !n).unwrap())
            };
            // The carry of the second node is the first one in the form.
            let ((x, y, z), (u, v, w)) = (of(4), of(0));
            ([x, y, z, u, v, w, c.xor(v, w).unwrap()], Lit::FALSE)
        });
        let adders = Adders::new(&logic, (1, &[]), &|_| 0).unwrap();
        let (mut solver, job, read) = (BatSolver::new(), Job::default(), Reading::same(&logic));
        let mut b = Block::new(&adders, &read, &mut solver, &job);
        let mut form = Form::new(3);
        for l in [x, u] {
            form.add(Atom::Node(l.node()), Coef::ONE);
        }
        form.add(Atom::Majority(inputs([x, y, z])), Coef::MAX);
        let two = |a: Lit, b: Lit| Atom::Product(a.node().min(b.node()), a.node().max(b.node()));
        form.add(two(v, w), Coef::MAX);
        form.add(two(u, p), Coef::MAX);
        let (right, extra) = b.close(&form, 3).unwrap();
        assert_eq!((right, extra.len()), (3, 2));
        let key = |of: [Lit; 3]| inputs(of);
        let found: Vec<_> = b.extra.iter().map(|g| (g.0, g.1, key(g.2))).collect();
        let want = [(x, [x, y, z]), (u, [u, v, w])].map(|(o, of)| (Output::Carry, o, key(of)));
        assert_eq!(found, want);
    }

    /// A product that is a carry by the range of its rows: `M(p, q, z)` is `a b`, where `p` and `q` are 0 without
    /// `a b`, never both 0 with it, and `z` is 1 when one of them is. The form has no node, and the gate that is
    /// the product is the output. Another product is asked and refused.
    #[test]
    fn a_product_can_be_a_carry() {
        for wrong in [false, true] {
            let (logic, [a, b, p, q, z, _]) = one_side(5, |c, l| {
                let (a, b) = (l[0], if wrong { l[4] } else { l[1] });
                let ab = c.and(l[0], l[1]).unwrap();
                let [m, n] = [l[2], !l[2]].map(|l2| c.and(l2, l[3]).unwrap());
                let (p, q) = (c.and(ab, !m).unwrap(), c.and(ab, !n).unwrap());
                let k = c.and(p, q).unwrap();
                let z = c.xor(k, l[3]).unwrap();
                let product = c.and(a, b).unwrap();
                ([a, b, p, q, z, product], Lit::FALSE)
            });
            let adders = Adders::new(&logic, (1, &[]), &|_| 0).unwrap();
            let (mut solver, job, read) = (BatSolver::new(), Job::default(), Reading::same(&logic));
            let mut block = Block::new(&adders, &read, &mut solver, &job);
            let mut form = Form::new(3);
            let two =
                |a: Lit, b: Lit| Atom::Product(a.node().min(b.node()), a.node().max(b.node()));
            form.add(two(a, b), Coef::ONE);
            form.add(Atom::Majority(inputs([p, q, z])), Coef::MAX);
            let (right, extra) = block.close(&form, 3).unwrap();
            assert_eq!((right, extra.len()), if wrong { (0, 0) } else { (3, 1) });
        }
    }

    /// `x y + z (x ^ y)` is the majority, but `x z + z (x ^ z)` is `z`: an atom for it would never cancel with
    /// the equation of an adder.
    #[test]
    fn two_halves_are_a_majority_of_three_nodes_only() {
        let (logic, [x, y, z, p, q]) = one_side(3, |c, l| {
            let (p, q) = (c.xor(l[0], l[1]).unwrap(), c.xor(l[0], l[2]).unwrap());
            ([l[0], l[1], l[2], p, q], Lit::FALSE)
        });
        let two = |a: Lit, b: Lit| Atom::Product(a.node().min(b.node()), a.node().max(b.node()));
        let of = |a: [Atom; 2]| {
            let mut form = Form::new(3);
            for a in a {
                form.add(a, Coef::ONE);
            }
            whole_majorities(&logic, &mut form);
            form.terms().map(|(a, _)| a.clone()).collect::<Vec<_>>()
        };
        assert_eq!(
            of([two(x, y), two(z, p)]),
            [Atom::Majority(inputs([x, y, z]))]
        );
        assert_eq!(of([two(x, z), two(z, q)]).len(), 2);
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
