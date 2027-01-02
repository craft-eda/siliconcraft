//! The counterexamples that wait to split the classes.

use crate::ProveError;
use crate::classes::Classes;
use crate::cone::{Cone, Lit};
use crate::patterns::Patterns;
use crate::sim::{LazySim, Values};

/// The counterexamples of candidate pairs that are collected, one pattern each, before they
/// are simulated to split the classes.
pub(crate) const CEX_BATCH: usize = 64;

/// The words that a buffer logs at most: one round over the whole cone takes no more
/// (`crate::shared`), and the words of one buffer all fix the same leaves, so none of them can
/// share a word with another.
pub(crate) const WORDS: usize = 64;

/// The stamp of the constant and the leaves, whose values are always up to date.
const ALWAYS: u32 = u32::MAX;

/// A counterexample, or a part of one: leaves and their values.
pub(crate) type Pattern = Vec<(u32, bool)>;

/// Bit-parallel 1-word rolling counterexample buffer with lazy stamped cone resimulation
/// (Mishchenko et al. 2006, section 3.1; ported along the lines of `craft-logic/src/fraig.rs`).
///
/// The 64 pattern slots start from word 0 of the initial patterns so leaves outside a query's
/// cone retain diverse random values. As SAT counterexamples arrive, their cone assignments and
/// distance-1 cone neighbours are packed immediately into free slots and gates in queried cones
/// are lazily re-evaluated before subsequent solver queries. Once a batch of 64 fills (or slots
/// collide), one simulation of the whole cone splits the candidate classes.
#[derive(Clone)]
pub(crate) struct RollingCex<'c> {
    cone: &'c Cone,
    /// The word of each leaf.
    word: Vec<u64>,
    /// Per leaf, the slots that a counterexample fixed.
    present: Vec<u64>,
    cursor: usize,
    packed: usize,
    /// The value of each node, up to date when its stamp is the epoch.
    val: Vec<u64>,
    stamp: Vec<u32>,
    epoch: u32,
    stack: Vec<u32>,
    /// The words that split the classes so far, for a caller that wants them.
    log: Option<Vec<Vec<u64>>>,
}

impl<'c> RollingCex<'c> {
    /// A buffer that starts from word 0 of `pats`, whose values are `v`.
    pub(crate) fn new(cone: &'c Cone, v: &Values, pats: &Patterns) -> RollingCex<'c> {
        let word: Vec<u64> = (0..cone.leaves()).map(|i| pats.row(i)[0]).collect();
        RollingCex {
            cone,
            present: vec![0; word.len()],
            word,
            cursor: CEX_BATCH - 1,
            packed: 0,
            val: (0..cone.end()).map(|n| v.node(n)[0]).collect(),
            stamp: (0..cone.end())
                .map(|n| if cone.is_gate(n) { 1 } else { ALWAYS })
                .collect(),
            epoch: 1,
            stack: Vec::new(),
            log: None,
        }
    }

    /// A buffer that starts from the word `word` of each leaf and keeps the words that split the
    /// classes ([`RollingCex::words`]).
    pub(crate) fn logged(cone: &'c Cone, word: Vec<u64>) -> RollingCex<'c> {
        let mut val = vec![0; cone.len()];
        for (&n, &w) in cone.leaf_nodes().iter().zip(&word) {
            if n != 0 {
                val[n as usize] = w;
            }
        }
        RollingCex {
            cone,
            present: vec![0; word.len()],
            word,
            cursor: CEX_BATCH - 1,
            packed: 0,
            val,
            stamp: (0..cone.end())
                .map(|n| if cone.is_gate(n) { 0 } else { ALWAYS })
                .collect(),
            epoch: 1,
            stack: Vec::new(),
            log: Some(Vec::new()),
        }
    }

    /// The word of each leaf of every batch of counterexamples so far, the unfinished one last.
    pub(crate) fn words(&self) -> impl Iterator<Item = &[u64]> {
        let last = (!self.is_empty()).then_some(self.word.as_slice());
        let done = self.log.iter().flatten().map(Vec::as_slice);
        done.chain(last).take(WORDS)
    }

    /// Whether no counterexample waits.
    pub(crate) fn is_empty(&self) -> bool {
        self.packed == 0
    }

    /// Whether a batch waits: [`RollingCex::flush`] is due.
    pub(crate) fn is_full(&self) -> bool {
        self.packed >= CEX_BATCH
    }

    fn set_leaf_bit(&mut self, i: usize, bit: usize, val: bool) {
        let mask = 1u64 << bit;
        let set = |w: &mut u64| {
            if val {
                *w |= mask;
            } else {
                *w &= !mask;
            }
        };
        set(&mut self.word[i]);
        let n = self.cone.leaf_nodes()[i];
        if n != 0 {
            set(&mut self.val[n as usize]);
        }
    }

    fn pack_try(&mut self, bit: usize, pat: &[(u32, bool)]) -> bool {
        let mask = 1u64 << bit;
        for &(idx, val) in pat {
            let i = idx as usize;
            if (self.present[i] & mask != 0) && (((self.word[i] >> bit) & 1 != 0) != val) {
                return false;
            }
        }
        for &(idx, val) in pat {
            let i = idx as usize;
            self.set_leaf_bit(i, bit, val);
            self.present[i] |= mask;
        }
        true
    }

    fn pack_neighbours(&mut self, bit: usize, pat: &[(u32, bool)]) {
        let limit = pat.len().min(CEX_BATCH - 1);
        for k in 0..limit {
            let local = (bit + k + 1) & (CEX_BATCH - 1);
            let mask = 1u64 << local;
            let flip_at = (k * pat.len()) / limit;
            for (pos, &(idx, val)) in pat.iter().enumerate() {
                let i = idx as usize;
                if self.present[i] & mask == 0 {
                    self.set_leaf_bit(i, local, val ^ (pos == flip_at));
                }
            }
        }
    }

    fn bump_epoch(&mut self) {
        self.epoch += 1;
        if self.epoch >= ALWAYS - 1 {
            for s in &mut self.stamp {
                if *s != ALWAYS {
                    *s = 0;
                }
            }
            self.epoch = 1;
        }
    }

    /// Packs `pat` and its distance-1 cone neighbours into the rolling buffer. Returns `false`
    /// when 64 counterexamples are already waiting or every slot collides on pinned leaves.
    pub(crate) fn try_add(&mut self, pat: &[(u32, bool)]) -> bool {
        if self.is_full() {
            return false;
        }
        if self.word.is_empty() {
            return true;
        }
        for _ in 0..CEX_BATCH {
            self.cursor = (self.cursor + 1) & (CEX_BATCH - 1);
            if self.pack_try(self.cursor, pat) {
                self.pack_neighbours(self.cursor, pat);
                self.bump_epoch();
                self.packed += 1;
                return true;
            }
        }
        false
    }

    /// Evaluates literal `lit` over all 64 patterns in the rolling buffer, updating only stale
    /// gates in its cone.
    fn eval(&mut self, lit: Lit) -> u64 {
        let root = lit.node();
        if self.stamp[root as usize] < self.epoch {
            self.stack.clear();
            self.stack.push(root);
            while let Some(&n) = self.stack.last() {
                let k = n as usize;
                if self.stamp[k] >= self.epoch {
                    self.stack.pop();
                    continue;
                }
                let [a, b] = self.cone.fanins(n);
                let before = self.stack.len();
                if self.stamp[a.node() as usize] < self.epoch {
                    self.stack.push(a.node());
                }
                if self.stamp[b.node() as usize] < self.epoch && b.node() != a.node() {
                    self.stack.push(b.node());
                }
                if self.stack.len() > before {
                    continue;
                }
                let (a, b) = (self.up_to_date(a), self.up_to_date(b));
                self.val[k] = if self.cone.is_xor(n) { a ^ b } else { a & b };
                self.stamp[k] = self.epoch;
                self.stack.pop();
            }
        }
        self.up_to_date(lit)
    }

    /// The value of a literal whose node is up to date.
    fn up_to_date(&self, l: Lit) -> u64 {
        let v = self.val[l.node() as usize];
        if l.is_compl() { !v } else { v }
    }

    /// Whether the patterns in the buffer do not tell `a` from `b`.
    pub(crate) fn same(&mut self, a: Lit, b: Lit) -> bool {
        self.eval(a) == self.eval(b)
    }

    /// The value of every leaf in the first pattern on which `a` and `b` differ.
    pub(crate) fn difference(&mut self, a: Lit, b: Lit) -> Option<Vec<bool>> {
        let d = self.eval(a) ^ self.eval(b);
        (d != 0).then(|| {
            let bit = d.trailing_zeros();
            self.word.iter().map(|w| w >> bit & 1 == 1).collect()
        })
    }

    /// Simulates the buffer on the whole cone, splits `classes` by it ([`Classes::refine`], with
    /// `rest`) and starts an empty batch.
    pub(crate) fn flush(
        &mut self,
        classes: &mut Classes,
        sim: &LazySim<'_>,
        rest: impl Iterator<Item = u32>,
    ) -> Result<(), ProveError> {
        if self.is_empty() {
            return Ok(());
        }
        if let Some(log) = &mut self.log
            && log.len() < WORDS
        {
            log.push(self.word.clone());
        }
        if let Some(word) = Patterns::from_rows(1, self.word.clone()) {
            let v = sim.run(&word)?;
            classes.refine(&v, rest);
            for n in 0..self.cone.end() {
                self.val[n as usize] = v.node(n)[0];
                if self.stamp[n as usize] != ALWAYS {
                    self.stamp[n as usize] = self.epoch;
                }
            }
        }
        self.present.fill(0);
        self.packed = 0;
        Ok(())
    }
}
