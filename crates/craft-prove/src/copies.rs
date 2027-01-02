//! Goals whose logic is that of an earlier goal with other nodes.
//!
//! A design with many equal units asks the same question for each of them. [`Copies::find`] looks for
//! goals whose whole logic, down to the leaves, is that of an earlier goal when the nodes are renamed
//! one to one. Only the earlier goals, the *originals*, are asked. What is proved for an original holds
//! for a copy with the nodes renamed: a claim is about all values of the leaves, so it does not matter
//! which leaves they are. A constant is a node of its own and never stands for a leaf. So [`Copies::ask`]
//! repeats the steps with the nodes of each copy, and the proof has all steps of every copy.
//!
//! Nothing is known about units here. A cone has no names, and equal units of a design share logic (an
//! enable, an address), so they are no separate parts of the graph either. The search goes by goals:
//!
//! 1. Each node gets a hash of its logic in which all leaves are alike. Equal hashes only make candidates.
//! 2. Two goals are compared node by node. What is found is kept as a [`Unit`]: a map from nodes of the
//!    originals to the nodes of one copy, one to one. The next goal goes into a unit that has nodes of its
//!    logic when it fits in there, so logic that many goals of a unit read is compared once.
//! 3. The bits of one word are copies together or originals together: the search for words reads them
//!    together.
//!
//! When the originals read more than half of the gates nothing is done, and the run is the one without the
//! search. What a question asks decides its patterns, and near the end of a budget these decide whether a
//! hard goal is proved.
//!
//! The originals are proved together, and a step can name a node of another original, which a unit does not
//! have. So each unit gets the steps that join nodes of its own ([`Order`]), and where such a step has no
//! copy the two nodes are asked directly ([`Copies::bridges`]). What is still missing, and every step that
//! reads it, is left out, and the goals that do not follow then are asked ([`Copies::ask_rest`]).
//!
//! Serial parts: the hash (one step a gate), the comparison, in which each goal depends on the units that the
//! goals before it made (at most [`WORK`] steps a node), and the order of the steps. They grow with the cone,
//! and take the place of the serial steps of the search over the same nodes, which cost more. The steps of
//! the copies are made in parallel, one unit a task. Memory: 16 bytes for each node, some 14 bytes for each
//! node of a unit, and the steps of the copies twice.

use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet, VecDeque};

use craft_kernel::{Csr, Job, csr_from_pairs, map_range, sort_by_key};
use hashbrown::HashTable;

use crate::cone::{Cone, Lit};
use crate::local::Cut;
use crate::parity::Parity;
use crate::proof::{Proof, Rule, Step};
use crate::shared::{Copied, Stopped, end, keep_words, prove_directly, words_that_hold};
use crate::sweep::add_stats;
use crate::task::{Assignment, Cause, Goal, Outcome, ProveError, ProveOpts, Task, Verdict};
use crate::word::WordProof;

/// The pairs of nodes that are compared at most, for each node of the cone. Goals that are left then are
/// originals.
const WORK: usize = 8;

/// The originals with one hash that a goal is compared with in one unit, at most.
const TRIES: usize = 4;

/// The units with logic of a goal that it is compared in, and the gates of the goal that are looked at for them.
const NEAR_UNITS: usize = 3;
const NEAR_GATES: usize = 64;

/// How often the steps of a unit are made again without those that rest on a step that has no copy there. A unit
/// that needs more has none, and its goals are asked.
const ROUNDS: usize = 8;

/// No unit, step or node.
const NONE: u32 = u32::MAX;

/// A map from nodes to nodes. It is never walked for a result without a sort.
#[derive(Default)]
struct Names(HashTable<(u32, u32)>);

fn hash_of(n: u32) -> u64 {
    craft_sim::mix(u64::from(n))
}

impl Names {
    fn get(&self, n: u32) -> Option<u32> {
        let e = self.0.find(hash_of(n), |e| e.0 == n)?;
        Some(e.1)
    }

    /// Adds a node that is not in it.
    fn add(&mut self, n: u32, m: u32) {
        self.0.insert_unique(hash_of(n), (n, m), |e| hash_of(e.0));
    }

    fn remove(&mut self, n: u32) {
        if let Ok(e) = self.0.find_entry(hash_of(n), |e| e.0 == n) {
            e.remove();
        }
    }
}

/// One copy of some logic: the node of the copy for each node of the originals in it.
type Unit = Names;

/// What the goals of a [`Task`] are copies of.
pub(crate) struct Copies {
    /// Per goal that is a copy its original and its unit.
    of: Vec<Option<(u32, u32)>>,
    units: Vec<Unit>,
    /// Per node the first unit that it is a copy in, [`NONE`] without one.
    first: Vec<u32>,
}

/// The state of the search.
struct Search<'a> {
    cone: &'a Cone,
    /// Per node the hash of its logic.
    hash: Vec<u64>,
    units: Vec<Unit>,
    /// Per node the first unit that it is a copy in, and the node that it is a copy of there.
    first: Vec<(u32, u32)>,
    /// The same for the other units of a node: `(unit, node, original)`.
    more: HashTable<(u32, u32, u32)>,
    /// What was added since the group of goals began: the unit, the node and its original.
    added: Vec<(u32, u32, u32)>,
    /// The originals by the hash of the goal: the place in `originals`.
    classes: BTreeMap<u64, u32>,
    originals: Vec<Vec<u32>>,
    /// Per class and unit the place of the next original. Equal goals of a unit are in the order of their originals.
    next: BTreeMap<(u32, u32), usize>,
    /// The entries of `next` that were changed since the group of goals began, as they were.
    moved: Vec<((u32, u32), usize)>,
    /// The unit of the last goal.
    last: u32,
    work: usize,
}

/// The key of a literal: the hash of its node, another one for the complement.
fn key(hash: &[u64], l: Lit) -> u64 {
    craft_sim::mix(hash[l.node() as usize] ^ u64::from(l.is_compl()))
}

/// Per node a hash of its logic, in which all leaves are alike and the order of the fanins does not count.
fn hashes(cone: &Cone) -> Vec<u64> {
    let mut hash = vec![0; cone.len()];
    hash[0] = 1;
    for n in 1..cone.end() {
        hash[n as usize] = if cone.is_gate(n) {
            let [a, b] = cone.fanins(n).map(|l| key(&hash, l));
            let both = craft_sim::mix(a.min(b)).wrapping_add(a.max(b));
            craft_sim::mix(both ^ u64::from(cone.is_xor(n)))
        } else {
            2
        };
    }
    hash
}

/// The hash of goal `g`.
fn goal_hash(hash: &[u64], g: Goal) -> u64 {
    let [a, b] = g.lits().map(|l| key(hash, l));
    let kind = u64::from(matches!(g, Goal::BothZero(..)));
    craft_sim::mix(craft_sim::mix(a ^ kind).wrapping_add(b))
}

/// Whether a goal says nothing: its two sides are one literal.
fn is_plain(g: Goal) -> bool {
    matches!(g, Goal::Equal(a, b) if a == b)
}

/// The goals in groups that are copies together, by the first goal of each: the bits of a word.
fn groups(task: &Task<'_>) -> Vec<Vec<u32>> {
    let mut out: Vec<Vec<u32>> = Vec::new();
    let mut words: BTreeMap<u32, usize> = BTreeMap::new();
    for (k, &g) in (0..).zip(task.goals) {
        if is_plain(g) {
            continue;
        }
        let word = task.words.get(k as usize).copied();
        match word.filter(|w| *w != Task::NO_WORD) {
            Some(w) => {
                let at = *words.entry(w).or_insert(out.len());
                if at == out.len() {
                    out.push(Vec::new());
                }
                out[at].push(k);
            }
            None => out.push(vec![k]),
        }
    }
    out
}

/// Whether the goals for which `is_asked` holds read at most half of the gates that all goals read.
fn is_worth_it(task: &Task<'_>, is_asked: impl Fn(u32) -> bool) -> bool {
    const ALL: u8 = 1;
    const ASKED: u8 = 2;
    let cone = task.cone;
    let mut read = vec![0u8; cone.len()];
    for (k, g) in (0..).zip(task.goals) {
        if !is_plain(*g) {
            let by = if is_asked(k) { ALL | ASKED } else { ALL };
            for l in g.lits() {
                read[l.node() as usize] |= by;
            }
        }
    }
    let (mut all, mut asked) = (0usize, 0usize);
    for n in (1..cone.end()).rev() {
        let by = read[n as usize];
        if by != 0 && cone.is_gate(n) {
            all += 1;
            asked += usize::from(by & ASKED != 0);
            for f in cone.fanins(n) {
                read[f.node() as usize] |= by;
            }
        }
    }
    asked < all && 2 * asked <= all
}

impl Search<'_> {
    /// The original of `m` in unit `k`.
    fn original(&self, k: u32, m: u32) -> Option<u32> {
        match self.first[m as usize] {
            (NONE, _) => None,
            (u, n) if u == k => Some(n),
            _ => {
                let h = craft_sim::mix(u64::from(k) << 32 | u64::from(m));
                self.more.find(h, |e| (e.0, e.1) == (k, m)).map(|e| e.2)
            }
        }
    }

    fn add(&mut self, k: u32, n: u32, m: u32) {
        self.units[k as usize].add(n, m);
        if self.first[m as usize].0 == NONE {
            self.first[m as usize] = (k, n);
        } else {
            let hash = |e: &(u32, u32, u32)| craft_sim::mix(u64::from(e.0) << 32 | u64::from(e.1));
            let e = (k, m, n);
            self.more.insert_unique(hash(&e), e, hash);
        }
        self.added.push((k, m, n));
    }

    /// Takes back what was added after the first `keep` nodes.
    fn take_back(&mut self, keep: usize) {
        for (k, m, n) in self.added.drain(keep..).rev() {
            self.units[k as usize].remove(n);
            if self.first[m as usize] == (k, n) {
                self.first[m as usize] = (NONE, 0);
            } else {
                let h = craft_sim::mix(u64::from(k) << 32 | u64::from(m));
                if let Ok(e) = self.more.find_entry(h, |e| (e.0, e.1) == (k, m)) {
                    e.remove();
                }
            }
        }
    }

    /// Whether goal `copy` is `of` with the nodes renamed as unit `k` has them, and adds the nodes that are new
    /// there. Nothing is added otherwise.
    ///
    /// The fanins of a gate are paired by their hashes. Two with one hash are paired when nothing else is left,
    /// as the nodes found by then say. A wrong pair there costs a copy.
    fn fits(&mut self, k: u32, of: Goal, copy: Goal) -> bool {
        let before = self.added.len();
        let mut stack: Vec<(Lit, Lit)> = of.lits().into_iter().zip(copy.lits()).collect();
        let mut alike: Vec<(u32, u32)> = Vec::new();
        loop {
            while let Some((x, y)) = stack.pop() {
                self.work += 1;
                if !self.pair(k, (x, y), &mut stack, &mut alike) {
                    self.take_back(before);
                    return false;
                }
            }
            let Some((n, m)) = alike.pop() else {
                return true;
            };
            let [a, b] = self.cone.fanins(n);
            let [c, d] = self.cone.fanins(m);
            let unit = &self.units[k as usize];
            let is = |x: Lit, y: Lit| unit.get(x.node()) == Some(y.node());
            let crossed = !is(a, c) && !is(b, d) && (is(a, d) || is(b, c));
            stack.extend(if crossed {
                [(b, c), (a, d)]
            } else {
                [(b, d), (a, c)]
            });
        }
    }

    /// Pairs one literal with its copy. False when they differ.
    fn pair(
        &mut self,
        k: u32,
        (x, y): (Lit, Lit),
        stack: &mut Vec<(Lit, Lit)>,
        alike: &mut Vec<(u32, u32)>,
    ) -> bool {
        let (n, m) = (x.node(), y.node());
        if x.is_compl() != y.is_compl() || (n == 0) != (m == 0) {
            return false;
        }
        if n == 0 {
            return true;
        }
        if let Some(known) = self.units[k as usize].get(n) {
            return known == m;
        }
        if self.hash[n as usize] != self.hash[m as usize] || self.original(k, m).is_some() {
            return false;
        }
        let cone = self.cone;
        if cone.is_gate(n) != cone.is_gate(m) || cone.is_xor(n) != cone.is_xor(m) {
            return false;
        }
        if cone.is_gate(n) {
            let [a, b] = cone.fanins(n);
            let [c, d] = cone.fanins(m);
            let [ka, kb, kc, kd] = [a, b, c, d].map(|l| key(&self.hash, l));
            if ka == kb {
                alike.push((n, m));
            } else if ka == kc && kb == kd {
                stack.extend([(b, d), (a, c)]);
            } else if ka == kd && kb == kc {
                stack.extend([(b, c), (a, d)]);
            } else {
                return false;
            }
        }
        self.add(k, n, m);
        true
    }

    /// The units that have gates of `g`, those next to the goal first.
    fn near(&self, g: Goal) -> Vec<u32> {
        let mut out = Vec::new();
        let mut queue: VecDeque<u32> = g.lits().map(Lit::node).into();
        for _ in 0..NEAR_GATES {
            let Some(m) = queue.pop_front() else {
                break;
            };
            let (u, _) = self.first[m as usize];
            if u != NONE && !out.contains(&u) {
                out.push(u);
                if out.len() == NEAR_UNITS {
                    break;
                }
            }
            if self.cone.is_gate(m) {
                queue.extend(self.cone.fanins(m).map(Lit::node));
            }
        }
        out
    }

    /// Finds the original of goal `g` of `goals`, with its unit.
    fn place(&mut self, goals: &[Goal], g: Goal) -> Option<(u32, u32)> {
        let class = *self.classes.get(&goal_hash(&self.hash, g))?;
        let count = self.originals[class as usize].len();
        let mut units = self.near(g);
        if self.last != NONE && !units.contains(&self.last) {
            units.push(self.last);
        }
        units.push(u32::try_from(self.units.len()).unwrap_or(NONE));
        for k in units {
            if k as usize == self.units.len() {
                self.units.push(Unit::default());
            }
            let from = self.next.get(&(class, k)).copied().unwrap_or(0);
            for i in 0..TRIES.min(count) {
                let at = (from + i) % count;
                let of = self.originals[class as usize][at];
                if self.fits(k, goals[of as usize], g) {
                    self.next.insert((class, k), at + 1);
                    self.moved.push(((class, k), from));
                    self.last = k;
                    return Some((of, k));
                }
            }
        }
        None
    }
}

impl Copies {
    /// The copies among the goals of `task`. `None` when asking the originals only would not save half of the logic.
    pub(crate) fn find(task: &Task<'_>) -> Option<Copies> {
        // An original answers for all its copies, so a stop at the first open goal would be another one.
        if task.stop_at_open || !task.hints.is_empty() || task.goals.len() < 2 {
            return None;
        }
        let (cone, goals) = (task.cone, task.goals);
        let hash = hashes(cone);
        let groups = groups(task);
        // The goals that are originals in any case: those of a group with a new hash.
        let mut is_asked = vec![false; goals.len()];
        let mut seen: BTreeSet<u64> = BTreeSet::new();
        let of = |k: &u32| goal_hash(&hash, goals[*k as usize]);
        for g in &groups {
            if !g.iter().all(|k| seen.contains(&of(k))) {
                seen.extend(g.iter().map(of));
                for &k in g {
                    is_asked[k as usize] = true;
                }
            }
        }
        if !is_worth_it(task, |k| is_asked[k as usize]) {
            return None;
        }
        let mut s = Search {
            cone,
            hash,
            units: Vec::new(),
            first: vec![(NONE, 0); cone.len()],
            more: HashTable::new(),
            added: Vec::new(),
            classes: BTreeMap::new(),
            originals: Vec::new(),
            next: BTreeMap::new(),
            moved: Vec::new(),
            last: NONE,
            work: 0,
        };
        let mut of = vec![None; goals.len()];
        for g in &groups {
            s.added.clear();
            s.moved.clear();
            let units = s.units.len();
            let mut placed = Vec::new();
            if s.work < WORK * cone.len() {
                for &k in g {
                    let Some(p) = s.place(goals, goals[k as usize]) else {
                        break;
                    };
                    placed.push(p);
                }
            }
            if placed.len() == g.len() {
                for (&k, p) in g.iter().zip(placed) {
                    of[k as usize] = Some(p);
                }
                continue;
            }
            s.take_back(0);
            for (at, was) in std::mem::take(&mut s.moved).into_iter().rev() {
                s.next.insert(at, was);
            }
            s.units.truncate(units);
            if s.last as usize >= units {
                s.last = NONE;
            }
            for &k in g {
                let h = goal_hash(&s.hash, goals[k as usize]);
                let new = u32::try_from(s.originals.len()).unwrap_or(NONE);
                let class = *s.classes.entry(h).or_insert(new);
                if class == new {
                    s.originals.push(Vec::new());
                }
                s.originals[class as usize].push(k);
            }
        }
        let units = s.units;
        let first = s.first.into_iter().map(|e| e.0).collect();
        is_worth_it(task, |k| of[k as usize].is_none()).then_some(Copies { of, units, first })
    }

    /// Asks the originals with `ask` and gives the answers to all goals of `task`.
    ///
    /// The allowance is that of the whole question: the originals of a design with many equal units are as hard as
    /// those of one unit.
    pub(crate) fn ask(
        &self,
        task: &Task<'_>,
        job: &Job,
        ask: impl Fn(&Task<'_>) -> Result<Outcome, Stopped>,
    ) -> Result<Outcome, Stopped> {
        let (cone, goals) = (task.cone, task.goals);
        let is_asked = |k: &usize| self.of[*k].is_none() && !is_plain(goals[*k]);
        let part = Part::new(task, (0..goals.len()).filter(is_asked).collect());
        let answers = |verdicts: Vec<Verdict>| {
            let mut all = vec![Verdict::Proved { steps: 0 }; goals.len()];
            part.answers(cone, verdicts, &mut all);
            self.answer_copies(task, &mut all);
            all
        };
        let mut out = ask(&part.task(task.opts)).map_err(|s| Stopped {
            why: s.why,
            verdicts: answers(s.verdicts),
        })?;
        out.verdicts = answers(out.verdicts);
        let proof = part.proof(cone, out.proof);
        drop(part);
        let (proof, to) = self
            .spread(cone, proof, (task.opts, job))
            .map_err(|why| Stopped {
                why,
                verdicts: out.verdicts.clone(),
            })?;
        out.proof = proof;
        out.stats.copies = number(self.of.iter().flatten().count());
        out.stats.asked = number(goals.len());
        self.ask_rest(task, out, to, ask)
    }

    /// Asks the copies that do not follow from the steps, and puts what proves them after these. An original can
    /// be proved through a node of another one, which has no name in the unit of the copy.
    fn ask_rest(
        &self,
        task: &Task<'_>,
        mut out: Outcome,
        mut to: Vec<Lit>,
        ask: impl Fn(&Task<'_>) -> Result<Outcome, Stopped>,
    ) -> Result<Outcome, Stopped> {
        let (cone, goals) = (task.cone, task.goals);
        let left: Vec<usize> = (0..goals.len())
            .filter(|&k| self.of[k].is_some())
            .filter(|&k| matches!(out.verdicts[k], Verdict::Proved { .. }))
            .filter(|&k| !holds(&mut to, goals[k]))
            .collect();
        if !left.is_empty() {
            let opts = ProveOpts {
                escalation: { task.opts.escalation }.saturating_sub(out.stats.conflicts.sum(true)),
                ..*task.opts
            };
            let part = Part::new(task, left);
            let mut again = ask(&part.task(&opts)).map_err(|s| {
                let mut verdicts = out.verdicts.clone();
                part.answers(cone, s.verdicts, &mut verdicts);
                Stopped {
                    why: s.why,
                    verdicts,
                }
            })?;
            part.answers(cone, again.verdicts, &mut out.verdicts);
            again.verdicts = Vec::new();
            let before = number(out.proof.gates.len());
            let first = cone.end();
            let proof =
                { part.proof(cone, again.proof) }.map(|n| if n < first { n } else { n + before });
            join_proof(cone, (&mut out.proof, &mut to), proof);
            out.stats.copies -= number(part.goals.len());
            add_stats(&mut out.stats, again.stats);
            for &k in &part.goals {
                if matches!(out.verdicts[k], Verdict::Proved { .. }) && !holds(&mut to, goals[k]) {
                    out.verdicts[k] = Verdict::Open(Cause::Budget);
                }
            }
        }
        let steps = out.proof.len();
        for v in &mut out.verdicts {
            if let Verdict::Proved { steps: s } = v {
                *s = steps;
            }
        }
        Ok(out)
    }

    /// Gives each copy the verdict of its original. The values of a refuted copy are those of the original at the
    /// leaves that stand for them. Copies that read no leaf in two ways share one assignment.
    fn answer_copies(&self, task: &Task<'_>, all: &mut [Verdict]) {
        // By the assignment of the originals, the values so far and the goals that wait for them.
        let mut open: BTreeMap<*const u64, Shared> = BTreeMap::new();
        for k in 0..all.len() {
            let Some((of, unit)) = self.of[k] else {
                continue;
            };
            let Verdict::Refuted(v) = &all[of as usize] else {
                all[k] = all[of as usize].clone();
                continue;
            };
            let leaves = leaves_under(task.cone, task.goals[of as usize]);
            let unit = &self.units[unit as usize];
            let values: Vec<(u32, bool)> = leaves
                .into_iter()
                .filter_map(|n| {
                    let m = unit.get(n)?;
                    let [i, j] = [n, m].map(|n| task.cone.leaf_of(n));
                    Some((j?, v.get(i? as usize)))
                })
                .collect();
            let s = open
                .entry(v.address())
                .or_insert_with(|| Shared::new(v.len()));
            if !s.takes(&values) {
                let full = std::mem::replace(s, Shared::new(v.len()));
                full.give(all);
                s.takes(&values);
            }
            s.goals.push(k);
        }
        for s in open.into_values() {
            s.give(all);
        }
    }

    /// The steps of `proof` with the names of each unit, all of which follow from the steps before them.
    ///
    /// A join that has no copy in a unit, no other unit that makes it and no [`Bridges`] is lost there, and so is
    /// each step that reads one of its nodes. What is lost in one unit can be what another one relied on, so this is repeated until
    /// nothing more is lost. It is rare that anything is.
    fn images(
        &self,
        cone: &Cone,
        proof: &Proof,
        index: (&Order, &Csr<u32>),
        with: (&ProveOpts, &Job),
    ) -> Result<Vec<Image>, ProveError> {
        let count = self.units.len();
        let mut lost: Vec<BTreeSet<u32>> = vec![BTreeSet::new(); count];
        let mut bridges = Bridges::new();
        let make = |k: usize, lost: &[BTreeSet<u32>], bridges: &Bridges| {
            self.image(number(k), (cone, proof), index, (lost, bridges))
        };
        let mut images = map_range(count, |k| make(k, &lost, &bridges));
        let wants: BTreeSet<Join> = images.iter().flat_map(|i| &i.lost).copied().collect();
        if !wants.is_empty() {
            bridges = Copies::bridges(cone, proof, &wants, with)?;
        }
        let mut again: Vec<usize> = (0..count).filter(|&k| !images[k].lost.is_empty()).collect();
        for _ in 0..ROUNDS {
            let new = map_range(again.len(), |i| make(again[i], &lost, &bridges));
            for (k, i) in again.into_iter().zip(new) {
                images[k] = i;
            }
            let bad: BTreeSet<usize> = (0..count).filter(|&k| !images[k].lost.is_empty()).collect();
            if bad.is_empty() {
                return Ok(images);
            }
            for &k in &bad {
                // Every step can read the constant. It stays what it is when a node is not joined to it.
                let of = images[k].lost.iter().flat_map(|(_, pair)| pair);
                lost[k].extend(of.filter(|n| **n != 0));
                self.lose_above(number(k), (cone, proof), &mut lost[k]);
            }
            // A unit can rely on a step of another one that reads a lost node.
            again = (0..count).collect();
        }
        // No copy has a proof then, and all are asked.
        Ok((0..count).map(|_| Image::default()).collect())
    }

    /// Adds the gates of unit `k` over the nodes `lost`.
    fn lose_above(&self, k: u32, (cone, proof): (&Cone, &Proof), lost: &mut BTreeSet<u32>) {
        let mut nodes: Vec<u32> = self.units[k as usize].0.iter().map(|e| e.0).collect();
        nodes.sort_unstable();
        for n in nodes.into_iter().filter(|&n| cone.is_gate(n)) {
            if cone.fanins(n).iter().any(|l| lost.contains(&l.node())) {
                lost.insert(n);
            }
        }
        // A new gate reads what is before it.
        for (n, of) in (cone.end()..).zip(&proof.gates) {
            if of.iter().any(|l| lost.contains(&l.node())) {
                lost.insert(n);
            }
        }
    }

    /// Which of the joins `wants` a solver call proves, with the merges that the steps before have made.
    ///
    /// A class can have a node that two nodes of a unit are proved equal to, and that is in the logic of another
    /// original. The unit has no copy of it, so the two are compared directly. Serial: the copies of their logic,
    /// for the few joins that need it. The calls are parallel.
    fn bridges(
        cone: &Cone,
        proof: &Proof,
        wants: &BTreeSet<Join>,
        with: (&ProveOpts, &Job),
    ) -> Result<Bridges, ProveError> {
        let whole;
        let cone = if proof.gates.is_empty() {
            cone
        } else {
            whole = cone
                .with_gates(&proof.gates)
                .map_err(|_| ProveError::TooLarge)?;
            &whole
        };
        let mut to: Vec<Lit> = (0..cone.end()).map(|n| Lit::new(n, false)).collect();
        let mut at = Vec::new();
        let mut done = 0;
        let mut asked = Vec::with_capacity(wants.len());
        for &(i, pair) in wants {
            for &s in &proof.steps[done..i as usize] {
                join(&mut to, s);
            }
            let canon = |l: Lit| stands(&to, l);
            let copy = Copied::new(cone, canon, pair.into_iter(), &mut at);
            let [a, b] = pair.map(|n| {
                let c = canon(Lit::new(n, false));
                Lit::new(at[c.node() as usize], c.is_compl())
            });
            copy.clear(&mut at);
            done = i as usize;
            // The two literals of the step are equal, and each node is one of them up to the complement.
            let step = proof.steps[done];
            let all = pair
                .map(|n| Lit::new(n, false))
                .into_iter()
                .chain([step.a, step.b]);
            let flip = all.fold(false, |f, l| f ^ canon(l).is_compl());
            asked.push(((i, pair), flip, copy, Goal::Equal(a, b.flip(flip))));
        }
        let goals: Vec<(&Copied, Goal)> = asked.iter().map(|(.., copy, g)| (copy, *g)).collect();
        let proved = prove_directly(&goals, with)?;
        let all = asked.into_iter().zip(proved);
        let all = all.filter_map(|((join, flip, ..), is_proved)| is_proved.then_some((join, flip)));
        Ok(all.collect())
    }

    /// The steps of `proof`, which is about the originals, with those of its copies, and what each node stands
    /// for after them.
    ///
    /// The steps of one unit, and of units that rest on each other, are together: the checker asks the solver about 64 neighbours at once, and these
    /// read the same logic then. So a step of a unit can find nodes merged that were not for the original, where
    /// the two share logic. The steps of a round have that too, whose tasks do not see each other. Only a word
    /// depends on it. So the proof is cut where a word reads the merges, and the copies of each part are right
    /// after it: there each unit has the merges that the originals have. Units share logic with each other, and
    /// a step that says nothing new is left out.
    ///
    /// The images of the units are made in parallel. Putting them in order is serial, because a step is new or not by those before it.
    fn spread(
        &self,
        cone: &Cone,
        mut proof: Proof,
        (opts, job): (&ProveOpts, &Job),
    ) -> Result<(Proof, Vec<Lit>), ProveError> {
        let given = number(proof.gates.len());
        let nodes = cone.len() + proof.gates.len();
        let order = Order::new(&proof);
        let readers: Vec<(u32, u32)> = { (0..).zip(&proof.gates) }
            .flat_map(|(g, of)| of.map(|l| (l.node(), g)))
            .collect();
        let readers = csr_from_pairs(nodes, &readers)?;
        let mut images = self.images(cone, &proof, (&order, &readers), (opts, job))?;
        drop((order, readers));
        // The new gates of a unit are numbered as if it was the only one.
        let first = cone.end() + given;
        for i in &mut images {
            let more = number(proof.gates.len()) - given;
            let f = |n: u32| if n < first { n } else { n + more };
            let own = std::mem::take(i).map(&f);
            proof.gates.extend(own.gates.iter().copied());
            *i = own;
        }
        // The parts of the proof: each ends where a word reads the merges.
        let mut ends: Vec<u32> = proof.words.iter().map(|w| w.after).collect();
        ends.push(number(proof.steps.len()));
        ends.sort_unstable();
        ends.dedup();
        // The units that rest on each other, which mostly are parts of one unit of the design, by the first of
        // them. Their steps are in the order of the steps that they repeat.
        let mut group: Vec<u32> = (0..number(images.len())).collect();
        for (k, i) in (0..).zip(&images) {
            for &u in &i.relies {
                let (a, b) = (root(&mut group, k), root(&mut group, u));
                group[a.max(b) as usize] = a.min(b);
            }
        }
        // The part, the group, the step, the unit and the place of the copy there.
        let mut copies: Vec<[u32; 5]> = Vec::new();
        for (k, i) in (0..).zip(&images) {
            let group = root(&mut group, k);
            let part = |step: u32| number(ends.partition_point(|&e| e <= step));
            copies.extend(
                (0..)
                    .zip(&i.steps)
                    .map(|(j, s)| [part(s.0), group, s.0, k, j]),
            );
        }
        sort_by_key(&mut copies, |c| *c);
        let mut copies = copies.into_iter().peekable();
        let mut to: Vec<Lit> = (0..cone.end() + number(proof.gates.len()))
            .map(|n| Lit::new(n, false))
            .collect();
        let given = std::mem::take(&mut proof.steps);
        let mut out = proof;
        // Per end the number of steps before it with their copies.
        let mut before = BTreeMap::new();
        let mut from = 0;
        for (part, &end) in (0..).zip(&ends) {
            for s in &given[from..end as usize] {
                out.steps.push(*s);
                join(&mut to, *s);
            }
            from = end as usize;
            while let Some([.., k, j]) = copies.next_if(|c| c[0] == part) {
                let image = &mut images[k as usize];
                let mut s = image.steps[j as usize].1;
                if !join(&mut to, s) {
                    continue;
                }
                match &mut s.by {
                    Rule::Table(k) => {
                        out.cuts.push(std::mem::take(&mut image.cuts[*k as usize]));
                        *k = number(out.cuts.len() - 1);
                    }
                    Rule::Parity(k) => {
                        let none = Parity {
                            gates: Vec::new(),
                            rest: Vec::new(),
                        };
                        let own = std::mem::replace(&mut image.parities[*k as usize], none);
                        out.parities.push(own);
                        *k = number(out.parities.len() - 1);
                    }
                    Rule::Word(k) => {
                        // All steps of a word read one entry.
                        let (word, at) = &mut image.words[*k as usize];
                        if let Some(w) = word.take() {
                            *at = number(out.words.len());
                            out.words.push(w);
                        }
                        *k = *at;
                    }
                    Rule::Hash(_) | Rule::Sat => {}
                }
                out.steps.push(s);
            }
            before.insert(end, out.len());
        }
        for w in &mut out.words {
            w.after = before[&w.after];
        }
        Ok((out, to))
    }
}

/// Some goals of a task, as a question about a copy of their logic.
struct Part {
    goals: Vec<usize>,
    copy: Copied,
    own: Vec<Goal>,
    words: Vec<u32>,
}

impl Part {
    fn new(task: &Task<'_>, goals: Vec<usize>) -> Part {
        let mut at = Vec::new();
        let roots = goals.iter().flat_map(|&k| task.goals[k].lits());
        let copy = Copied::new(task.cone, |l| l, roots.map(Lit::node), &mut at);
        let lit = |l: Lit| Lit::new(at[l.node() as usize], l.is_compl());
        let own = goals.iter().map(|&k| task.goals[k].map(lit)).collect();
        let words = goals.iter().filter_map(|&k| task.words.get(k).copied());
        let words = words.collect();
        Part {
            goals,
            copy,
            own,
            words,
        }
    }

    fn task<'a>(&'a self, opts: &'a ProveOpts) -> Task<'a> {
        Task {
            cone: &self.copy.cone,
            goals: &self.own,
            hints: &[],
            opts,
            stop_at_open: false,
            words: &self.words,
        }
    }

    /// Puts the verdicts of the part to those of all goals of the question about `cone`.
    fn answers(&self, cone: &Cone, verdicts: Vec<Verdict>, all: &mut [Verdict]) {
        for (&k, v) in self.goals.iter().zip(verdicts) {
            all[k] = match v {
                Verdict::Refuted(v) => Verdict::Refuted(self.copy.assignment(&v, cone.leaves())),
                v => v,
            };
        }
    }

    /// A proof of the part as one about `cone`. New gates are numbered from its end.
    fn proof(&self, cone: &Cone, proof: Proof) -> Proof {
        let end = self.copy.cone.end();
        proof.map(|n| match self.copy.from.get(n as usize) {
            Some(&n) => n,
            None => cone.end() + (n - end),
        })
    }
}

/// Makes the two literals of `s` one in `to`. False when they are already.
fn join(to: &mut [Lit], s: Step) -> bool {
    let (a, b) = (end(to, s.a), end(to, s.b));
    let (low, high) = if a.node() < b.node() { (a, b) } else { (b, a) };
    if low.node() != high.node() {
        to[high.node() as usize] = low.flip(high.is_compl());
    }
    low.node() != high.node()
}

/// What `l` stands for at the end of `to`.
fn stands(to: &[Lit], mut l: Lit) -> Lit {
    loop {
        let up = to[l.node() as usize].flip(l.is_compl());
        if up == l {
            return l;
        }
        l = up;
    }
}

/// Whether goal `g` follows when each node stands for `to`.
fn holds(to: &mut [Lit], g: Goal) -> bool {
    let [a, b] = g.lits().map(|l| end(to, l));
    match g {
        Goal::Equal(..) => a == b,
        Goal::BothZero(..) => (a, b) == (Lit::FALSE, Lit::FALSE),
    }
}

/// Puts the steps of `next` after those of `proof`, with the merges `to`. A word of `next` reads nodes through more
/// merges here, so the steps end before the first one that does not hold any more.
fn join_proof(cone: &Cone, (proof, to): (&mut Proof, &mut Vec<Lit>), mut next: Proof) {
    let end = number(to.len());
    to.extend((0..number(next.gates.len())).map(|n| Lit::new(end + n, false)));
    let mark = vec![true; cone.len()];
    let good = words_that_hold((cone, &mark), to.clone(), &next);
    keep_words(&mut next, &good);
    for w in &mut next.words {
        w.after += proof.len();
    }
    for &s in &next.steps {
        join(to, s);
    }
    proof.append(next);
}

/// A position as a number of an entry or a node: a proof has fewer than 2^32 of each.
fn number(k: usize) -> u32 {
    u32::try_from(k).unwrap_or(u32::MAX)
}

/// The steps of a proof with the nodes of one unit.
#[derive(Default)]
struct Image {
    /// Each with the number of the step that it is a copy of, in that order.
    steps: Vec<(u32, Step)>,
    cuts: Vec<Cut>,
    parities: Vec<Parity>,
    /// The words, each until it is in the proof, and then its number there.
    words: Vec<(Option<WordProof>, u32)>,
    /// The new gates. They have numbers after those of the proof.
    gates: Vec<[Lit; 2]>,
    /// The joins that nothing makes, without those of two nodes that are lost already.
    lost: Vec<Join>,
    /// The units whose steps make joins of this one.
    relies: BTreeSet<u32>,
}

/// A step that joins two nodes of a unit: its number, and the two nodes.
type Join = (u32, [u32; 2]);

/// The joins that a solver call proves without the nodes that the step names, and whether the second node is the
/// complement.
type Bridges = BTreeMap<Join, bool>;

impl Image {
    fn map(self, f: &impl Fn(u32) -> u32) -> Image {
        let lit = |l: Lit| Lit::new(f(l.node()), l.is_compl());
        if self.gates.is_empty() {
            return self;
        }
        Image {
            steps: { self.steps.into_iter() }
                .map(|(i, s)| (i, s.map(f)))
                .collect(),
            cuts: self.cuts.into_iter().map(|c| c.map(f)).collect(),
            parities: self.parities.into_iter().map(|p| p.map(f)).collect(),
            words: { self.words.into_iter() }
                .map(|(w, at)| (w.map(|w| w.map(f)), at))
                .collect(),
            gates: self.gates.into_iter().map(|g| g.map(lit)).collect(),
            lost: self.lost,
            relies: self.relies,
        }
    }
}

/// The nodes of the originals that `unit` has, with the new gates of `proof` whose operands it has, the names of
/// these gates, and the gates. `gates` has the new gates by what they read. Those of the proof are numbered from
/// `first`, and the names from `new`.
fn new_gates(
    unit: &Unit,
    proof: &Proof,
    gates: &Csr<u32>,
    [first, new]: [u32; 2],
) -> (Vec<u32>, Names, Vec<[Lit; 2]>) {
    let mut nodes: Vec<u32> = unit.0.iter().map(|e| e.0).chain([0]).collect();
    // The new gates whose operands are in the unit. They only read earlier ones.
    let mut added = Vec::new();
    let mut names = Names::default();
    let mut ask: BTreeSet<u32> = BTreeSet::new();
    for &n in &nodes {
        ask.extend(gates.row(n as usize));
    }
    while let Some(g) = ask.pop_first() {
        let read = proof.gates[g as usize].map(|l| {
            let m = match l.node() {
                0 => Some(0),
                n if n < first => unit.get(n),
                n => names.get(n),
            };
            m.map(|m| Lit::new(m, l.is_compl()))
        });
        if let [Some(a), Some(b)] = read {
            let n = first + g;
            names.add(n, new + number(added.len()));
            added.push([a, b]);
            nodes.push(n);
            ask.extend(gates.row(n as usize));
        }
    }
    (nodes, names, added)
}

/// A proof read through names that can be missing.
struct Renamed<'a, F> {
    proof: &'a Proof,
    name: F,
    missed: Cell<bool>,
}

impl<F: Fn(u32) -> Option<u32>> Renamed<'_, F> {
    fn node(&self, n: u32) -> u32 {
        (self.name)(n).unwrap_or_else(|| {
            self.missed.set(true);
            0
        })
    }

    /// `f` of the names, `None` when it asked for one that is missing.
    fn whole<T>(&self, f: impl FnOnce(&dyn Fn(u32) -> u32) -> T) -> Option<T> {
        self.missed.set(false);
        let x = f(&|n| self.node(n));
        (!self.missed.get()).then_some(x)
    }

    /// Step `i` with the names, and its entry as [`Entry`] has it.
    fn step(&self, i: u32) -> Option<(Step, Entry)> {
        let s = self.proof.steps[i as usize];
        self.whole(|f| {
            let entry = match s.by {
                Rule::Hash(_) | Rule::Sat => Entry::None,
                Rule::Table(k) => Entry::Cut(self.proof.cuts[k as usize].clone().map(&f)),
                Rule::Parity(k) => Entry::Parity(self.proof.parities[k as usize].clone().map(&f)),
                Rule::Word(k) => Entry::Word(k),
            };
            (s.map(&f), entry)
        })
    }

    fn word(&self, k: u32) -> Option<WordProof> {
        self.whole(|f| self.proof.words[k as usize].clone().map(&f))
    }
}

/// What the rule of a step refers to. Many steps have one word, so it is only named here.
enum Entry {
    None,
    Cut(Cut),
    Parity(Parity),
    Word(u32),
}

impl Copies {
    /// The steps of `proof` with the names of unit `k`, without those that read a node `lost` there. `order` tells
    /// which steps join nodes of the unit, `gates` has the new gates by what they read.
    fn image(
        &self,
        k: u32,
        (cone, proof): (&Cone, &Proof),
        (order, gates): (&Order, &Csr<u32>),
        (lost, bridges): (&[BTreeSet<u32>], &Bridges),
    ) -> Image {
        let mut out = Image::default();
        let unit = &self.units[k as usize];
        let first = cone.end();
        let new = first + number(proof.gates.len());
        let (nodes, names);
        (nodes, names, out.gates) = new_gates(unit, proof, gates, [first, new]);
        // The names in a unit; the new gates are those of this one.
        let name = |u: u32, n: u32| match n {
            0 => Some(0),
            n if lost[u as usize].contains(&n) => None,
            n if n < first => self.units[u as usize].get(n),
            n => names.get(n).filter(|_| u == k),
        };
        let renamed = |u: u32| Renamed {
            proof,
            name: move |n| name(u, n),
            missed: Cell::new(false),
        };
        let own = renamed(k);
        let mut words: BTreeMap<u32, Option<u32>> = BTreeMap::new();
        // Per unit and word whether the unit has it.
        let mut others: BTreeMap<(u32, u32), bool> = BTreeMap::new();
        for (i, pair) in order.joins(&nodes) {
            let copy = own.step(i).and_then(|(mut s, entry)| {
                match entry {
                    Entry::None => {}
                    Entry::Cut(c) => {
                        s.by = Rule::Table(number(out.cuts.len()));
                        out.cuts.push(c);
                    }
                    Entry::Parity(p) => {
                        s.by = Rule::Parity(number(out.parities.len()));
                        out.parities.push(p);
                    }
                    Entry::Word(w) => {
                        let at = words.entry(w).or_insert_with(|| {
                            out.words.push((Some(own.word(w)?), 0));
                            Some(number(out.words.len() - 1))
                        });
                        s.by = Rule::Word((*at)?);
                    }
                }
                Some(s)
            });
            if let Some(s) = copy {
                out.steps.push((i, s));
                continue;
            }
            let is_lost = |n: &u32| *n == 0 || lost[k as usize].contains(n);
            if pair.iter().all(is_lost) {
                continue;
            }
            let Some([x, y]) = own.whole(|f| pair.map(f)) else {
                out.lost.push((i, pair));
                continue;
            };
            // Two nodes that the unit shares with the originals are joined by the step itself.
            if [x, y] == pair {
                continue;
            }
            // A unit with the same two nodes can have the whole step.
            let other = [x, y].map(|m| self.first.get(m as usize).copied().unwrap_or(NONE));
            let makes_it = |u: &u32| {
                if *u == NONE || *u == k {
                    return false;
                }
                let of = renamed(*u);
                if of.whole(|f| pair.map(f)) != Some([x, y]) {
                    return false;
                }
                match of.step(i) {
                    Some((_, Entry::Word(w))) => *others
                        .entry((*u, w))
                        .or_insert_with(|| of.word(w).is_some()),
                    s => s.is_some(),
                }
            };
            if let Some(u) = other.into_iter().find(makes_it) {
                out.relies.insert(u);
            } else if let Some(&flip) = bridges.get(&(i, pair)) {
                let (a, b, by) = (Lit::new(x, false), Lit::new(y, flip), Rule::Sat);
                out.steps.push((i, Step { a, b, by }));
            } else {
                out.lost.push((i, pair));
            }
        }
        out
    }
}

/// The nodes in an order in which the steps join neighbours only: each step joins two runs of nodes that are one
/// class each. So the step that joins two nodes is the last one between them, and the steps that join the nodes
/// of a unit are found without a look at the others.
struct Order {
    /// The place of each node that a step names.
    places: Names,
    /// A tree over the places: the leaf of place `i` is the step that joins it with place `i + 1`, [`NONE`]
    /// when none does, and every other entry is the largest of its two.
    last: Vec<u32>,
}

impl Order {
    /// Serial: each step reads what those before it joined. One pass over the steps.
    fn new(proof: &Proof) -> Order {
        let both = |s: &Step| [s.a.node(), s.b.node()];
        let mut nodes: Vec<u32> = proof.steps.iter().flat_map(both).collect();
        nodes.sort_unstable();
        nodes.dedup();
        let own = |n: u32| nodes.partition_point(|&m| m < n);
        // Per run its parent, and at the root its first and last node. Per node the next one and the step.
        let mut up: Vec<u32> = (0..number(nodes.len())).collect();
        let mut ends: Vec<[u32; 2]> = up.iter().map(|&n| [n; 2]).collect();
        let mut next = vec![(NONE, NONE); nodes.len()];
        for (i, s) in (0..).zip(&proof.steps) {
            let [a, b] = both(s).map(|n| root(&mut up, number(own(n))));
            if a != b {
                let (x, y) = (ends[a as usize], ends[b as usize]);
                next[x[1] as usize] = (y[0], i);
                up[b as usize] = a;
                ends[a as usize] = [x[0], y[1]];
            }
        }
        let width = nodes.len().next_power_of_two();
        let mut last = vec![NONE; 2 * width];
        let mut places = Names::default();
        let mut at = 0;
        for k in 0..number(nodes.len()) {
            if root(&mut up, k) != k {
                continue;
            }
            let mut n = ends[k as usize][0];
            while n != NONE {
                places.add(nodes[n as usize], number(at));
                let (to, step) = next[n as usize];
                last[width + at] = step;
                at += 1;
                n = to;
            }
        }
        for i in (1..width).rev() {
            last[i] = last[2 * i].max(last[2 * i + 1]);
        }
        Order { places, last }
    }

    /// The steps that join two classes with nodes of `nodes`, in order, each with two nodes that it joins.
    fn joins(&self, nodes: &[u32]) -> Vec<Join> {
        let place = |&n: &u32| Some((self.places.get(n)?, n));
        let mut at: Vec<(u32, u32)> = nodes.iter().filter_map(place).collect();
        at.sort_unstable();
        let mut out: Vec<Join> = { at.windows(2) }
            .map(|w| (self.between(w[0].0, w[1].0), [w[0].1, w[1].1]))
            .filter(|(step, _)| *step != NONE)
            .collect();
        out.sort_unstable();
        out
    }

    /// The last step between places `a` and `b`, [`NONE`] when they are in two classes.
    fn between(&self, a: u32, b: u32) -> u32 {
        let width = self.last.len() / 2;
        let (mut a, mut b) = (a as usize + width, b as usize + width);
        let mut most = 0;
        let mut see = |x: u32| most = most.max(x);
        while a < b {
            if a & 1 == 1 {
                see(self.last[a]);
                a += 1;
            }
            if b & 1 == 1 {
                b -= 1;
                see(self.last[b]);
            }
            (a, b) = (a / 2, b / 2);
        }
        most
    }
}

fn root(up: &mut [u32], mut n: u32) -> u32 {
    while up[n as usize] != n {
        up[n as usize] = up[up[n as usize] as usize];
        n = up[n as usize];
    }
    n
}

/// The nodes of the leaves that goal `g` reads.
fn leaves_under(cone: &Cone, g: Goal) -> Vec<u32> {
    let mut seen = BTreeSet::new();
    let mut stack = g.lits().map(Lit::node).to_vec();
    let mut out = Vec::new();
    while let Some(n) = stack.pop() {
        if n != 0 && seen.insert(n) {
            if cone.is_gate(n) {
                stack.extend(cone.fanins(n).map(Lit::node));
            } else {
                out.push(n);
            }
        }
    }
    out
}

/// One assignment for several copies that fail as the same original.
struct Shared {
    values: Vec<Option<bool>>,
    goals: Vec<usize>,
}

impl Shared {
    fn new(leaves: usize) -> Shared {
        Shared {
            values: vec![None; leaves],
            goals: Vec::new(),
        }
    }

    /// Sets the values of some leaves. False when one has another value, and nothing is set.
    fn takes(&mut self, values: &[(u32, bool)]) -> bool {
        let differs = |&(i, x): &(u32, bool)| self.values[i as usize] == Some(!x);
        if values.iter().any(differs) {
            return false;
        }
        for &(i, x) in values {
            self.values[i as usize] = Some(x);
        }
        true
    }

    /// Refutes its goals. A leaf without a value is 0: no goal reads it.
    fn give(self, all: &mut [Verdict]) {
        let v: Assignment = self.values.iter().map(|x| *x == Some(true)).collect();
        for k in self.goals {
            all[k] = Verdict::Refuted(v.clone());
        }
    }
}
