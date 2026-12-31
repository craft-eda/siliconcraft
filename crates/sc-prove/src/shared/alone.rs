//! The word of a hard pair as a question of its own.
//!
//! A pair that stays open after long calls can be a bit of a word that is easy: a product at the end of
//! its budget is proved with some patterns and not with others, and in a large question the patterns are
//! counterexamples of everything else. So the search for the word starts again with nothing but the word:
//! the logic of all its bits, also of those that are proved, and patterns of its own. That makes the answer
//! independent of what else is asked.
//!
//! The caller says which goals are the bits of one word ([`Task::words`]). For each hard pair the goal with
//! the fewest levels of logic over it is taken, and with it its word. The proof goes into that of the large
//! question, so what waits over the pair is merged and not only the goals of the word. All its steps are
//! about nodes that both have. A [`WordProof`] reads nodes through the steps before it, and in the large
//! question there are more of these. So it is checked again there, and the proof ends before the first one
//! that does not hold.
//!
//! The words are asked one after the other, each with the parallel tasks of a run: what one of them merges
//! can decide the next pair. Memory: a copy of the logic of one word, and a table for the nodes of the cone.

use std::collections::{BTreeMap, BTreeSet, BinaryHeap};

use sc_kernel::map_range;

use super::{CHEAP, Copied, Effort, Kind, Run, end};
use crate::adders::Logic;
use crate::cone::Lit;
use crate::linear::Coef;
use crate::proof::{Proof, Rule};
use crate::sweep::first_rung;
use crate::task::{Goal, ProveError, ProveOpts, Task, Verdict};
use crate::word::{Adder, WordProof, holds};

/// The words of a question that are asked, at most.
const WORDS: usize = 64;

/// The bits of a word at least. Fewer are never one ([`crate::word`]).
const LEAST: usize = 3;

/// The conflicts that the repeated calls of one word may use, in budgets of a call. The 34 bits of a
/// product and a sum in `ibex.full` need fewer than 8 with each of 15 seeds.
const EFFORT: u64 = 32;

/// The gates that the words of a small question may have together.
const GATES: usize = 1 << 12;

/// The words of a question, and what was asked.
pub(super) struct Alone {
    /// The goals of each word.
    goals: BTreeMap<u32, Vec<usize>>,
    /// The pairs that were looked at. Each gets one word.
    pairs: BTreeSet<u32>,
    asked: usize,
    /// The gates that the words may still have together: they cost a part of the whole question at most.
    gates: usize,
}

impl Alone {
    pub(super) fn new(task: &Task<'_>) -> Alone {
        let mut goals: BTreeMap<u32, Vec<usize>> = BTreeMap::new();
        for (k, &w) in task.words.iter().enumerate().filter(|_| task.opts.local) {
            goals.entry(w).or_default().push(k);
        }
        let is_word = |n: usize| (LEAST..=Coef::BITS as usize).contains(&n);
        goals.retain(|&w, of| {
            w != Task::NO_WORD && is_word(of.len()) && of.len() < task.goals.len()
        });
        Alone {
            goals,
            pairs: BTreeSet::new(),
            asked: 0,
            gates: (task.cone.len() / usize::try_from(CHEAP).unwrap_or(1)).max(GATES),
        }
    }
}

impl Run<'_> {
    /// Asks the words over the open pairs of `live` that had [`crate::SharedOpts::alone`] longer calls, and sweeps what is
    /// over them. `left` is the allowance. Gives the rounds, `None` when nothing was proved.
    pub(super) fn words_alone(
        &mut self,
        alone: &mut Alone,
        live: &mut Vec<u32>,
        base: Effort,
        left: &mut u64,
    ) -> Result<Option<u32>, ProveError> {
        if alone.goals.is_empty() || alone.asked == WORDS {
            return Ok(None);
        }
        let before = self.proof.len();
        let mut at = Vec::new();
        for (n, word) in self.words_over(live, alone) {
            if !alone.pairs.insert(n) || self.is_replaced(n) || alone.asked == WORDS {
                continue;
            }
            // No second time for a word: the answer would be the same.
            let Some(goals) = alone.goals.remove(&word) else {
                continue;
            };
            let roots = goals.iter().flat_map(|&k| self.goals[k].lits());
            let copy = Copied::new(self.cone, |l| l, roots.map(Lit::node), &mut at);
            if copy.cone.len() <= alone.gates {
                alone.gates -= copy.cone.len();
                alone.asked += 1;
                self.ask_alone(&goals, (&copy, &at), left)?;
            }
            copy.clear(&mut at);
        }
        if self.proof.len() == before {
            return Ok(None);
        }
        self.ask_all_again(live);
        self.rounds(Kind::Sweep, live, base, None).map(Some)
    }

    /// The open pairs of `live` that had [`crate::SharedOpts::alone`] longer calls, each with the word of the open goal over
    /// it that has the fewest levels of logic; the pair with the lowest goal first.
    ///
    /// Serial, two passes over the gates. It runs when all open pairs had their longer calls.
    fn words_over(&self, live: &[u32], alone: &Alone) -> Vec<(u32, u32)> {
        let is_hard =
            |n: &u32| self.rung[*n as usize] >= self.shared.alone && !alone.pairs.contains(n);
        let hard: Vec<u32> = self.open_of(live).filter(is_hard).collect();
        if hard.is_empty() {
            return Vec::new();
        }
        let mut level = vec![0u32; self.cone.len()];
        for n in (1..self.cone.end()).filter(|&n| self.cone.is_gate(n)) {
            let below = self.cone.fanins(n).map(|l| level[l.node() as usize]);
            level[n as usize] = 1 + below[0].max(below[1]);
        }
        let mut best: Vec<Option<(u32, u32)>> = vec![None; self.cone.len()];
        let lower = |at: &mut Option<(u32, u32)>, new: (u32, u32)| {
            *at = Some(at.map_or(new, |old| old.min(new)));
        };
        for (&word, of) in &alone.goals {
            for &k in of.iter().filter(|&&k| self.verdicts[k].is_open()) {
                let [_, b] = self.goals[k].lits();
                let at = &mut best[self.canon(b).node() as usize];
                lower(at, (level[b.node() as usize], word));
            }
        }
        for n in (self.cone.split()..self.cone.end()).rev() {
            if let Some(own) = best[n as usize]
                && self.cone.is_gate(n)
            {
                for f in self.cone.fanins(n) {
                    lower(&mut best[self.canon(f).node() as usize], own);
                }
            }
        }
        let over = hard
            .into_iter()
            .filter_map(|n| Some((best[n as usize]?, n)));
        let mut over: Vec<((u32, u32), u32)> = over.collect();
        over.sort_unstable();
        over.into_iter().map(|((_, word), n)| (n, word)).collect()
    }

    /// Asks the goals `which` of one word on the copy of their logic, `at` the copy of each node, and takes
    /// the proof in.
    fn ask_alone(
        &mut self,
        which: &[usize],
        (copy, at): (&Copied, &[u32]),
        left: &mut u64,
    ) -> Result<(), ProveError> {
        let lit = |l: Lit| Lit::new(at[l.node() as usize], l.is_compl());
        let goals = which.iter().map(|&k| self.goals[k].map(lit));
        let goals: Vec<Goal> = goals.collect();
        let given = (EFFORT * first_rung(self.opts)).min(*left / 2);
        let opts = ProveOpts {
            escalation: given,
            ..*self.opts
        };
        let task = Task {
            cone: &copy.cone,
            goals: &goals,
            hints: &[],
            opts: &opts,
            stop_at_open: false,
            words: &[],
        };
        let _span = tracing::info_span!("shared_alone", bits = which.len()).entered();
        let mut run = Run::new(&task, self.shared, self.job)?;
        run.is_word = true;
        let mut own = given;
        let out = run.all(&task, &mut own).map_err(|e| e.why)?;
        *left -= given - own;
        self.stats.conflicts = self.stats.conflicts.plus(out.stats.conflicts);
        self.stats.merged += out.stats.merged;
        self.stats.hashed += out.stats.hashed;
        self.stats.words_alone += 1;
        for (&k, v) in which.iter().zip(&out.verdicts) {
            if let (true, Verdict::Refuted(v)) = (self.verdicts[k].is_open(), v) {
                self.verdicts[k] = Verdict::Refuted(copy.assignment(v, self.cone.leaves()));
            }
        }
        self.take_steps(copy.proof(out.proof));
        self.settle_goals();
        Ok(())
    }

    /// Puts the steps of `proof`, a proof about some nodes of the cone, after those so far. It ends before
    /// the first word that does not hold with the merges of both.
    fn take_steps(&mut self, mut proof: Proof) {
        let base = self.proof.len();
        let good = self.words_that_hold(&proof);
        if let Some(bad) = good.iter().position(|is_good| !is_good) {
            let rests = |r: Rule| matches!(r, Rule::Word(k) if k as usize >= bad);
            let first = proof.steps.iter().position(|s| rests(s.by));
            proof.steps.truncate(first.unwrap_or(proof.steps.len()));
            proof.words.truncate(bad);
        }
        for w in &mut proof.words {
            w.after += base;
        }
        let mut heap = BinaryHeap::new();
        for s in &proof.steps {
            self.join(s.a, s.b, &mut heap);
        }
        self.proof.append(proof);
        self.settle(heap);
        if !self.fanouts.is_empty() {
            let seeds = self.above();
            self.match_first(seeds);
        }
    }

    /// Per word of `proof`, whether its sum is 0 when nodes are read through the merges so far and the steps
    /// of `proof` that it reads.
    ///
    /// The merges are serial and in the order of the steps, as [`Run::apart`]. The words are parallel.
    fn words_that_hold(&self, proof: &Proof) -> Vec<bool> {
        let mut by_steps: BTreeMap<u32, Vec<usize>> = BTreeMap::new();
        for (k, w) in proof.words.iter().enumerate() {
            by_steps.entry(w.after).or_default().push(k);
        }
        let mut good = vec![false; proof.words.len()];
        let mut to = self.to.clone();
        let mut done = 0;
        for (after, which) in by_steps {
            for s in &proof.steps[done..after as usize] {
                let (a, b) = (end(&mut to, s.a), end(&mut to, s.b));
                let (low, high) = if a.node() < b.node() { (a, b) } else { (b, a) };
                if low.node() != high.node() {
                    to[high.node() as usize] = low.flip(high.is_compl());
                }
            }
            done = after as usize;
            for n in 0..self.cone.end() {
                to[n as usize] = end(&mut to, Lit::new(n, false));
            }
            let of = map_range(which.len(), |i| {
                self.word_holds(&proof.words[which[i]], &to)
            });
            for (k, is_good) in which.into_iter().zip(of) {
                good[k] = is_good;
            }
        }
        good
    }

    /// Whether the sum of `w` is 0 when each node stands for `to`.
    fn word_holds(&self, w: &WordProof, to: &[Lit]) -> bool {
        let canon = |l: Lit| to[l.node() as usize].flip(l.is_compl());
        let bits = w.bits.iter().flatten().map(|l| l.node());
        let of_adder = |a: &Adder| {
            let [x, y, z] = a.of.map(Lit::node);
            [a.gate, a.out.node(), x, y, z]
        };
        let roots = bits.chain(w.adders.iter().flat_map(of_adder));
        let logic = Logic::new(self.cone, &self.mark, canon, roots);
        let node = |n: u32| {
            let at = logic.from.partition_point(|&m| m < n);
            u32::try_from(at).unwrap_or(u32::MAX)
        };
        let lit = |l: Lit| logic.canon(Lit::new(node(l.node()), l.is_compl()));
        let adders = w.adders.iter().map(|a| Adder {
            out: lit(a.out),
            of: a.of.map(lit),
            gate: node(a.gate),
            ..*a
        });
        let own = WordProof {
            after: 0,
            bits: w.bits.iter().map(|b| b.map(lit)).collect(),
            adders: adders.collect(),
        };
        holds(&logic, &own)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, reason = "tests")]

    use sc_kernel::Job;
    use sc_sat::Budget;

    use super::*;
    use crate::cone::Cone;
    use crate::proof::Step;
    use crate::shared::SharedOpts;

    /// A word is taken over only when its sum is 0 there, and nothing that rests on another one is.
    #[test]
    fn a_proof_ends_before_a_word_that_does_not_hold() {
        let mut c = Cone::new(3, 0);
        let x: Vec<Lit> = (0..3).map(|i| c.leaf(i).unwrap()).collect();
        let one = |c: &mut Cone| {
            let ab = c.xor(x[0], x[1]).unwrap();
            [ab, c.xor(x[1], x[2]).unwrap(), c.and(ab, x[2]).unwrap()]
        };
        let a = one(&mut c);
        c.second_side();
        let b = one(&mut c);
        let goals = [0, 1, 2].map(|k| Goal::Equal(a[k], b[k]));
        let opts = ProveOpts {
            sim_words: 1,
            budget: Budget::conflicts(1),
            escalation: 0,
            members: 1,
            local: true,
            seed: 1,
        };
        let task = Task {
            cone: &c,
            goals: &goals,
            hints: &[],
            opts: &opts,
            stop_at_open: false,
            words: &[],
        };
        let shared = SharedOpts::default();
        let job = Job::default();
        let word = |bits: Vec<[Lit; 2]>| WordProof {
            after: 0,
            bits,
            adders: Vec::new(),
        };
        let step = |k: usize, by| Step {
            a: b[k],
            b: a[k],
            by,
        };
        let steps = |second: Vec<[Lit; 2]>| {
            let mut run = Run::new(&task, &shared, &job).unwrap();
            run.take_steps(Proof {
                steps: vec![
                    step(0, Rule::Word(0)),
                    step(1, Rule::Word(1)),
                    step(2, Rule::Sat),
                ],
                words: vec![word(vec![[a[0], b[0]]]), word(second)],
                ..Proof::default()
            });
            assert!(run.holds(goals[0]));
            let words = run.proof.words.len();
            let sat = run.proof.steps.iter().any(|s| s.by == Rule::Sat);
            (words, sat, run.holds(goals[1]))
        };
        assert_eq!(steps(vec![[a[1], b[1]]]), (2, true, true));
        assert_eq!(steps(vec![[a[1], b[2]]]), (1, false, false));
    }
}
