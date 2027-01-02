//! SAT sweeping: the port of ABC `&fraig -x`.
//!
//! Source: `berkeley-abc/abc` at `bd23a971519f70b1a8dbb8d0a2c0574eeb69af69`,
//! `src/proof/cec/cecSatG2.c`: `Cec4_ManSetParams` (the defaults), `Cec4_ManPerformSweeping` (the
//! flow), `Cec4_RefineInit`, `Cec4_RefineClasses`, `Cec4_RefineOneClass` (the candidate classes),
//! `Cec4_ManSimulate` (a round of simulation), `Cec4_ManGeneratePatterns` and
//! `Cec4_ManGeneratePatterns_rec` (the guided simulation), `Cec4_ManPackAddPattern` (patterns packed
//! into the words), `Cec4_ManFindRepr`, `Cec4_ManSolveTwo` and `Cec4_ManSweepNode` (the SAT
//! checks). The command `&fraig -x` is `Abc_CommandAbc9Fraig` in `src/base/abci/abc.c`.
//! Basis: `[@mishchenko05; @mishchenko06c]` (`docs/references.toml`).
//!
//! The flow: random simulation gives candidate classes (nodes with equal values, or opposite
//! values, on every pattern; the representative is the lowest node); guided simulation makes
//! patterns that tell the members of a class apart from the structure; then the nodes are taken
//! in order, each is built in the new hashed network and, when it has a representative, a SAT
//! query with a conflict budget decides the pair. A proof merges the node; a counter-example is
//! a new pattern (it refines the classes at the next simulation); a pair the budget leaves open
//! stays apart and is counted.
//!
//! Restructured against the source:
//! - the simulation is `craft-sim` over the whole network; where ABC re-simulates the cone of the
//!   nodes it compares (`Cec4_ManSimulate_rec`), the whole graph is evaluated when a row is
//!   needed after new counter-examples (the same values, more work per counter-example);
//! - one solver (`craft-sat`), no solver type; the conflict budget is of the call, the job is the
//!   caller's;
//! - the counter-example holds the inputs of the cones of the two nodes (the other inputs keep
//!   their random bits, as in ABC);
//! - the "failed" mark is kept on the node of the new network (ABC sets it on the number of the
//!   old network and reads it on the new one);
//! - nodes with another tag are never merged (the key of the hashing holds the tag);
//! - the seeds of the generator differ from ABC's, so the patterns differ; with every SAT call
//!   decided the merges depend only on the classes (see the parity test).

use std::cmp::Ordering;

use craft_kernel::Job;
use craft_sat::Model;

use crate::algo::{AigOps, Edit};
use crate::net::Kind;
use crate::network::{LocalLit, Network};
use crate::storage::{Faults, Storage};
use crate::sweep::{
    Cnf, Dense, InPlace, PairResult, Rng, Sim, Snapshot, SweepError, SweepStats, Target, plain_gate,
};

pub(crate) const NONE: u32 = u32::MAX;

/// The parameters (`Cec4_ManSetParams`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FraigParams {
    /// The words of 64 patterns of the simulation (`nWords`).
    pub words: usize,
    /// The rounds of random simulation after the first (`nRounds`).
    pub rounds: usize,
    /// The rounds of guided simulation (`nGenIters`).
    pub gen_iters: usize,
    /// The guided simulation stops when a round makes fewer patterns than `tries / iters_max`
    /// (`nItersMax`).
    pub iters_max: usize,
    /// The conflict budget of a SAT call (`nBTLimit`); a node next to a node whose pair was
    /// left open gets a tenth of it. `None`: no limit but the job.
    pub conflicts: Option<u64>,
    /// The calls after which the solver may be dropped (`nCallsRecycle`).
    pub recycle_calls: u32,
    /// The variables above which it is dropped (`nSatVarMax`; 0: never).
    pub sat_vars: usize,
    /// The seed of the pattern generator.
    pub seed: u64,
}

impl Default for FraigParams {
    fn default() -> Self {
        FraigParams {
            words: 4,
            rounds: 10,
            gen_iters: 100,
            iters_max: 2000,
            conflicts: Some(1_000_000),
            recycle_calls: 500,
            sat_vars: 1000,
            seed: 1,
        }
    }
}

/// What a step of the explicit stack of `gen_rec` does next.
enum Step {
    Return(bool),
    Tail(u32, bool),
    Call(u32, bool, Cont),
}

/// The work of a call after its first child.
#[derive(Clone, Copy)]
enum Cont {
    AndTrue {
        f1: LocalLit,
    },
    Xor {
        f1: LocalLit,
        value: bool,
        first_false: bool,
    },
}

enum Pair {
    Proved,
    Disproved,
    Open,
}

pub(crate) struct Man<'a> {
    pub(crate) x: &'a Dense,
    pub(crate) p: FraigParams,
    pub(crate) n: u32,
    pub(crate) n_in: u32,
    pub(crate) sim: Sim,
    pub(crate) rng: Rng,
    /// The pattern bits of the inputs that hold a pattern (`vSimsPi`), `words` per input node.
    pub(crate) present: Vec<u64>,
    /// The last pattern bit used (`iPatsPi`).
    pub(crate) pats: usize,
    pub(crate) repr: Vec<u32>,
    pub(crate) next: Vec<u32>,
    pub(crate) color: Vec<bool>,
    pub(crate) proved: Vec<bool>,
    pub(crate) failed: Vec<bool>,
    pub(crate) dirty: bool,
    /// Bit 0: the node was given the value 0; bit 1: the value 1 (`fMark0`, `fMark1`).
    pub(crate) mark: Vec<u8>,
    pub(crate) cands: Vec<u32>,
    pub(crate) pos_read: usize,
    pub(crate) pos_write: usize,
    pub(crate) stats: SweepStats,
    /// The fault of the tests: a frozen node stays in the classes.
    pub(crate) frozen_in_classes: bool,
    /// The patterns added to the inputs since the rows were all made (`epoch`), and the epoch
    /// each row was last made for (`stamp`): the rows of a cone are made again on demand
    /// (`Cec4_ManSimulate_rec`), and all rows are current after a whole simulation (`flushed`).
    pub(crate) epoch: u32,
    pub(crate) flushed: u32,
    pub(crate) stamp: Vec<u32>,
}

impl<'a> Man<'a> {
    /// The state of the simulation stage for `x`: no classes yet.
    pub(crate) fn new(x: &'a Dense, p: FraigParams) -> Result<Man<'a>, SweepError> {
        let n = x.num_nodes();
        let n_in = x.num_inputs();
        Ok(Man {
            x,
            p,
            n,
            n_in,
            sim: Sim::new(x, p.words)?,
            rng: Rng::new(p.seed),
            present: vec![0; (n_in as usize + 1) * p.words],
            pats: 0,
            repr: vec![NONE; n as usize],
            next: vec![NONE; n as usize],
            color: vec![false; n as usize],
            proved: vec![false; n as usize],
            failed: vec![false; n as usize],
            dirty: false,
            mark: vec![0; n as usize],
            cands: Vec::new(),
            pos_read: 0,
            pos_write: 0,
            stats: SweepStats::default(),
            frozen_in_classes: false,
            epoch: 0,
            flushed: 0,
            stamp: vec![0; n as usize],
        })
    }
}

impl Man<'_> {
    pub(crate) fn phase(&self, n: u32) -> bool {
        self.sim.row(n)[0] & 1 == 1
    }

    fn flip(&self, n: u32) -> u64 {
        if self.phase(n) { u64::MAX } else { 0 }
    }

    /// Equal values, or opposite values, on every pattern (`Cec4_ObjSimEqual`).
    pub(crate) fn sim_equal(&self, a: u32, b: u32) -> bool {
        self.cmp_sig(a, b) == Ordering::Equal
    }

    /// The order of the values with the first pattern (all inputs 0) made 0.
    fn cmp_sig(&self, a: u32, b: u32) -> Ordering {
        let (fa, fb) = (self.flip(a), self.flip(b));
        let (ra, rb) = (self.sim.row(a), self.sim.row(b));
        for w in 0..self.sim.words() {
            let o = (ra[w] ^ fa).cmp(&(rb[w] ^ fb));
            if o != Ordering::Equal {
                return o;
            }
        }
        Ordering::Equal
    }

    /// The groups of two or more among `members` (ascending) with the same values, each as
    /// head (its lowest node) first (`Cec4_RefineOneClass`). The sort is stable and parallel.
    fn split(&self, members: &[u32]) -> Vec<Vec<u32>> {
        let mut order = members.to_vec();
        craft_kernel::sort_by(&mut order, |&a, &b| self.cmp_sig(a, b));
        let mut groups = Vec::new();
        let mut i = 0;
        while i < order.len() {
            let mut j = i + 1;
            while j < order.len() && self.sim_equal(order[i], order[j]) {
                j += 1;
            }
            if j - i >= 2 {
                groups.push(order[i..j].to_vec());
            }
            i = j;
        }
        groups
    }

    /// Makes the groups the classes of `members`: the head is the representative of the rest.
    fn set_classes(&mut self, members: &[u32], groups: &[Vec<u32>]) {
        for &m in members {
            self.repr[m as usize] = NONE;
            self.next[m as usize] = NONE;
        }
        for g in groups {
            for k in 1..g.len() {
                self.repr[g[k] as usize] = g[0];
                self.next[g[k - 1] as usize] = g[k];
            }
        }
    }

    /// Splits the nodes of `members` (ascending) by their values: a group of two or more is a
    /// class with its lowest node as representative.
    pub(crate) fn refine_members(&mut self, members: &[u32]) {
        let groups = self.split(members);
        self.set_classes(members, &groups);
    }

    pub(crate) fn class_of(&self, head: u32) -> Vec<u32> {
        let mut v = vec![head];
        let mut m = self.next[head as usize];
        while m != NONE {
            v.push(m);
            m = self.next[m as usize];
        }
        v
    }

    /// The first classes: every node in one class, split by the values (`Cec4_RefineInit`).
    fn init_classes(&mut self) {
        self.sim.eval();
        self.dirty = false;
        // a frozen node is in no class: it has a tag of its own in the copy (`FROZEN_TAG`)
        let all: Vec<u32> = (0..self.n)
            .filter(|&i| {
                self.frozen_in_classes
                    || self
                        .x
                        .gate(i)
                        .is_none_or(|g| g.tag & crate::frozen::FROZEN_TAG == 0)
            })
            .collect();
        self.refine_members(&all);
    }

    /// A round of simulation: the classes whose members differ are split (`Cec4_ManSimulate`).
    /// The scan for members that differ from their representative and the split of each class
    /// run in parallel; the classes are set in the order of their heads' first differing member.
    pub(crate) fn simulate(&mut self) {
        self.sim.eval();
        self.dirty = false;
        self.flushed = self.epoch;
        let this = &*self;
        let differing = craft_kernel::compact(this.n as usize, |i| {
            let r = this.repr[i];
            i > this.n_in as usize && r != NONE && !this.sim_equal(r, u32::try_from(i).unwrap_or(0))
        });
        let mut flagged = Vec::new();
        for i in differing {
            let r = self.repr[i as usize];
            if !self.color[r as usize] {
                self.color[r as usize] = true;
                flagged.push(r);
            }
        }
        for &r in &flagged {
            self.color[r as usize] = false;
        }
        let this = &*self;
        let done: Vec<(Vec<u32>, Vec<Vec<u32>>)> = craft_kernel::map_range(flagged.len(), |k| {
            let members = this.class_of(flagged[k]);
            let groups = this.split(&members);
            (members, groups)
        });
        for (members, groups) in done {
            self.set_classes(&members, &groups);
        }
    }

    /// New random words in the inputs; the first pattern stays all 0 (`Cec4_ManSimulateCis`).
    fn simulate_inputs(&mut self) {
        for i in 1..=self.n_in {
            for w in 0..self.sim.words() {
                let v = self.rng.word();
                self.sim.row_mut(i)[w] = v;
            }
            self.sim.row_mut(i)[0] <<= 1;
        }
        self.pats = 0;
    }

    pub(crate) fn input_bit(&self, node: u32, bit: usize) -> bool {
        self.sim.row(node)[bit / 64] >> (bit % 64) & 1 == 1
    }

    pub(crate) fn flip_input_bit(&mut self, node: u32, bit: usize) {
        self.sim.row_mut(node)[bit / 64] ^= 1u64 << (bit % 64);
    }

    /// Whether the row of `n` is current for the patterns added so far.
    fn row_current(&self, n: u32) -> bool {
        self.flushed == self.epoch || self.stamp[n as usize] == self.epoch
    }

    /// `Cec4_ManSimulate_rec`: makes the rows of the cone of `root` again for the patterns added
    /// since the last whole simulation. A gate is made again at most once while no pattern is
    /// added (the sweep adds them between its checks, so once for each round of it): the work is
    /// the gates of the cones that were not made since.
    pub(crate) fn resim(&mut self, root: u32) {
        let words = self.sim.words();
        let mut stack = vec![root];
        while let Some(&top) = stack.last() {
            let Some(g) = self.x.gate(top).copied() else {
                stack.pop();
                continue;
            };
            if self.row_current(top) {
                stack.pop();
                continue;
            }
            let mut waiting = false;
            for l in g.fanins {
                let f = l.node();
                if self.x.gate(f).is_some() && !self.row_current(f) {
                    stack.push(f);
                    waiting = true;
                }
            }
            if waiting {
                continue;
            }
            let mask = |l: LocalLit| if l.is_compl() { u64::MAX } else { 0 };
            let (m0, m1) = (mask(g.fanins[0]), mask(g.fanins[1]));
            for w in 0..words {
                let a = self.sim.row(g.fanins[0].node())[w] ^ m0;
                let b = self.sim.row(g.fanins[1].node())[w] ^ m1;
                self.sim.row_mut(top)[w] = match g.kind {
                    Kind::And => a & b,
                    Kind::Xor => a ^ b,
                };
            }
            self.stamp[top as usize] = self.epoch;
            stack.pop();
        }
    }

    /// `Cec4_ManFindRepr` on the rows made again for the patterns added so far: the representative
    /// of `i` when it still has the values of `i`, else the first member of its class that has
    /// them (`decided` says which members are out: proved or open), else none. The classes are
    /// not changed: only a whole simulation does that.
    pub(crate) fn local_repr(&mut self, i: u32, decided: &dyn Fn(u32) -> bool) -> Option<u32> {
        let r = self.repr[i as usize];
        self.resim(i);
        self.resim(r);
        if self.sim_equal(i, r) {
            return Some(r);
        }
        let mut m = self.next[r as usize];
        while m != NONE && m != i {
            if !decided(m) {
                self.resim(m);
                if self.sim_equal(i, m) {
                    return Some(m);
                }
            }
            m = self.next[m as usize];
        }
        None
    }

    fn present_bit(&self, node: u32, bit: usize) -> bool {
        self.present[node as usize * self.sim.words() + bit / 64] >> (bit % 64) & 1 == 1
    }

    fn clear_present(&mut self) {
        self.present.iter_mut().for_each(|w| *w = 0);
    }

    /// `Cec4_ManPackAddPatternTry`: the pattern in bit `bit` when no input of it holds another.
    fn pack_try(&mut self, bit: usize, lits: &[(u32, bool)]) -> bool {
        for &(n, v) in lits {
            if self.present_bit(n, bit) && self.input_bit(n, bit) != v {
                return false;
            }
        }
        let words = self.sim.words();
        for &(n, v) in lits {
            self.present[n as usize * words + bit / 64] |= 1u64 << (bit % 64);
            if self.input_bit(n, bit) != v {
                self.flip_input_bit(n, bit);
            }
        }
        true
    }

    /// `Cec4_ManPackAddPatterns`: the patterns with one input of the pattern flipped, next to it.
    fn pack_neighbours(&mut self, bit: usize, lits: &[(u32, bool)]) {
        let limit = lits.len().min(64 * self.sim.words() - 1);
        for k in 0..limit {
            let local = (bit + k + 1) % limit + 1;
            for (i, &(n, v)) in lits.iter().enumerate() {
                if self.present_bit(n, local) {
                    continue;
                }
                let want = v ^ (i == k);
                if self.input_bit(n, local) != want {
                    self.flip_input_bit(n, local);
                }
            }
        }
    }

    /// `Cec4_ManPackAddPattern`: the number of tries used, or all the bits when none was free.
    fn pack_add(&mut self, lits: &[(u32, bool)], extend: bool) -> usize {
        let total = 64 * self.sim.words();
        let mut k = 1;
        while k < total - 1 {
            self.pats += 1;
            if self.pats == total - 1 {
                self.pats = 1;
            }
            if self.pack_try(self.pats, lits) {
                if extend {
                    self.pack_neighbours(self.pats, lits);
                }
                return k;
            }
            k += 1;
        }
        self.pats = k;
        if self.pack_try(self.pats, lits) && extend {
            self.pack_neighbours(self.pats, lits);
        }
        total
    }

    fn lit_has(&self, f: LocalLit, v: bool) -> bool {
        let m = self.mark[f.node() as usize];
        if v ^ f.is_compl() {
            m & 2 != 0
        } else {
            m & 1 != 0
        }
    }

    fn assigned(&self, f: LocalLit) -> bool {
        self.mark[f.node() as usize] != 0
    }

    /// `Cec4_ObjFan0IsImpliedValue`: the fanin `f` is a gate that its marked fanins force to
    /// the value `v` at the literal.
    fn implied(&self, f: LocalLit, v: bool) -> bool {
        if f.node() <= self.n_in {
            return false;
        }
        let v = v ^ f.is_compl();
        let Some((_, g)) = plain_gate(self.x, f.node()) else {
            return false;
        };
        if v {
            self.lit_has(g[0], true) && self.lit_has(g[1], true)
        } else {
            self.lit_has(g[0], false) || self.lit_has(g[1], false)
        }
    }

    /// `Cec4_ManGeneratePatterns_rec` on an explicit stack (a deep network does not overflow
    /// the call stack): gives `node` the value `value` and the nodes it needs, down to inputs,
    /// which go to `pat`; `false` on a conflict.
    fn gen_rec(
        &mut self,
        node: u32,
        value: bool,
        pat: &mut Vec<(u32, bool)>,
        visit: &mut Vec<u32>,
    ) -> bool {
        let mut conts: Vec<Cont> = Vec::new();
        let mut step = self.gen_enter(node, value, pat, visit);
        loop {
            let ret = match step {
                Step::Return(b) => b,
                Step::Tail(n, v) => {
                    step = self.gen_enter(n, v, pat, visit);
                    continue;
                }
                Step::Call(n, v, c) => {
                    conts.push(c);
                    step = self.gen_enter(n, v, pat, visit);
                    continue;
                }
            };
            // A result goes to the caller that waits for it; a conflict goes through all.
            if !ret {
                return false;
            }
            match conts.pop() {
                None => return true,
                Some(c) => step = self.gen_resume(c),
            }
        }
    }

    /// The part of a call before its first child.
    fn gen_enter(
        &mut self,
        node: u32,
        value: bool,
        pat: &mut Vec<(u32, bool)>,
        visit: &mut Vec<u32>,
    ) -> Step {
        self.mark[node as usize] |= if value { 2 } else { 1 };
        visit.push(node);
        let Some((kind, g)) = plain_gate(self.x, node) else {
            if node != 0 {
                pat.push((node, value));
            }
            return Step::Return(true);
        };
        let (f0, f1) = (g[0], g[1]);
        if kind == Kind::Xor {
            let (a0, a1) = (self.assigned(f0), self.assigned(f1));
            if a0 && a1 {
                return Step::Return(value == (self.lit_has(f0, true) ^ self.lit_has(f1, true)));
            }
            if a0 {
                return Step::Tail(f1.node(), value ^ self.lit_has(f0, true));
            }
            if a1 {
                return Step::Tail(f0.node(), value ^ self.lit_has(f1, true));
            }
            let first_false = self.rng.word() & 1 == 1;
            return Step::Call(
                f0.node(),
                !first_false,
                Cont::Xor {
                    f1,
                    value,
                    first_false,
                },
            );
        }
        if value {
            if self.lit_has(f0, false) || self.lit_has(f1, false) {
                return Step::Return(false);
            }
            if !self.lit_has(f0, true) {
                return Step::Call(f0.node(), !f0.is_compl(), Cont::AndTrue { f1 });
            }
            return self.gen_resume(Cont::AndTrue { f1 });
        }
        if self.lit_has(f0, true) && self.lit_has(f1, true) {
            return Step::Return(false);
        }
        if self.lit_has(f0, false) || self.lit_has(f1, false) {
            return Step::Return(true);
        }
        let (n0, n1) = (f0.node(), f1.node());
        let (c0, c1) = (f0.is_compl(), f1.is_compl());
        if self.lit_has(f0, true) {
            return Step::Tail(n1, c1);
        }
        if self.lit_has(f1, true) {
            return Step::Tail(n0, c0);
        }
        if self.implied(f0, false) {
            Step::Tail(n0, c0)
        } else if self.implied(f1, false) || self.implied(f0, true) {
            Step::Tail(n1, c1)
        } else if self.implied(f1, true) {
            Step::Tail(n0, c0)
        } else if self.rng.word() & 1 == 1 {
            Step::Tail(n1, c1)
        } else {
            Step::Tail(n0, c0)
        }
    }

    /// The part of a call after its first child gave `true`.
    fn gen_resume(&self, c: Cont) -> Step {
        match c {
            Cont::AndTrue { f1 } => {
                if self.lit_has(f1, true) {
                    Step::Return(true)
                } else {
                    Step::Tail(f1.node(), !f1.is_compl())
                }
            }
            Cont::Xor {
                f1,
                value,
                first_false,
            } => {
                // The second operand takes the value that completes the XOR, unless it has
                // one: then it decides.
                let need = if first_false { value } else { !value };
                if self.lit_has(f1, !need) {
                    Step::Return(false)
                } else if self.lit_has(f1, need) {
                    Step::Return(true)
                } else {
                    Step::Tail(f1.node(), need)
                }
            }
        }
    }

    /// `Cec4_ManGeneratePatternOne`: a pattern with `repr = rv` and `cand = cv`.
    fn gen_one(
        &mut self,
        repr: u32,
        rv: bool,
        cand: u32,
        cv: bool,
        pat: &mut Vec<(u32, bool)>,
    ) -> bool {
        if repr == 0 && rv {
            return false;
        }
        pat.clear();
        let mut visit = Vec::new();
        let ok = (repr == 0 || self.gen_rec(repr, rv, pat, &mut visit))
            && self.gen_rec(cand, cv, pat, &mut visit);
        for n in visit {
            self.mark[n as usize] = 0;
        }
        ok
    }

    fn cand_start(&mut self) {
        self.cands = (1..self.n)
            .filter(|&i| self.repr[i as usize] != NONE)
            .collect();
        for i in 0..self.cands.len() {
            let j = self.rng.below(self.cands.len());
            self.cands.swap(i, j);
        }
        self.pos_read = 0;
        self.pos_write = 0;
    }

    /// `Cec4_ManCandIterNext`: the next node that still has a representative, or 0.
    fn cand_next(&mut self) -> u32 {
        while !self.cands.is_empty() {
            let c = self.cands[self.pos_read];
            let keep = self.repr[c as usize] != NONE;
            if keep {
                self.cands[self.pos_write] = c;
                self.pos_write += 1;
            }
            self.pos_read += 1;
            if self.pos_read == self.cands.len() {
                self.cands.truncate(self.pos_write);
                self.pos_write = 0;
                self.pos_read = 0;
            }
            if keep {
                return c;
            }
        }
        0
    }

    /// `Cec4_ManGeneratePatterns`: patterns that tell a node from its representative; `true`
    /// while it is worth another round.
    fn generate(&mut self, job: &Job) -> Result<bool, SweepError> {
        let words = self.sim.words();
        let n_pats = 100 * 64 * words;
        let (mut count, mut tries) = (0usize, n_pats);
        self.pats = 0;
        self.clear_present();
        let mut pat = Vec::new();
        for i in 0..n_pats {
            if i.trailing_zeros() >= 10 {
                job.check()?;
            }
            let c = self.cand_next();
            if c == 0 {
                continue;
            }
            let r = self.repr[c as usize];
            let (cv, rv) = (self.phase(c), self.phase(r));
            let mut ok = self.gen_one(r, rv, c, !cv, &mut pat);
            if !ok {
                ok = self.gen_one(r, !rv, c, cv, &mut pat);
            }
            if ok {
                let ret = self.pack_add(&pat, true);
                count += 1;
                if ret == 64 * words || count == 8 * 64 * words {
                    tries = i;
                    break;
                }
            }
        }
        self.stats.guided += u32::try_from(count).unwrap_or(u32::MAX);
        Ok(count >= tries / self.p.iters_max.max(1))
    }

    /// The simulation of `Cec4_ManPerformSweeping`: one round makes the classes, `rounds` more
    /// split them, then the guided rounds.
    pub(crate) fn simulation_stage(&mut self, job: &Job) -> Result<(), SweepError> {
        job.check()?;
        self.simulate_inputs();
        self.init_classes();
        for _ in 0..self.p.rounds {
            job.check()?;
            self.simulate_inputs();
            self.simulate();
        }
        self.cand_start();
        let mut go = true;
        for _ in 0..self.p.gen_iters {
            if !go {
                break;
            }
            job.check()?;
            self.simulate_inputs();
            go = self.generate(job)?;
            self.simulate();
        }
        self.pats = 0;
        self.clear_present();
        Ok(())
    }

    /// The rows are those of the current input bits (`Cec4_ManSimulate_rec` for the whole graph).
    fn fresh(&mut self) {
        if self.dirty {
            self.sim.eval();
            self.dirty = false;
        }
    }

    /// `Cec4_ManFindRepr`: the representative, or an earlier member of its class that has the
    /// values of `i` on all the patterns so far.
    fn find_repr(&mut self, i: u32) -> Option<u32> {
        let r = self.repr[i as usize];
        self.fresh();
        if self.sim_equal(i, r) {
            return Some(r);
        }
        let mut m = self.next[r as usize];
        while m != NONE && m != i {
            if !(self.proved[m as usize] || self.failed[m as usize]) && self.sim_equal(i, m) {
                return Some(m);
            }
            m = self.next[m as usize];
        }
        None
    }
}

struct Sweeper<'a, T: Target> {
    m: Man<'a>,
    nw: T,
    cnf: Cnf,
    calls_since: u32,
    fails: Vec<bool>,
    /// The visit stamps of [`Sweeper::cone_pattern`], by node of the new network, and the stamp of
    /// the current call: no array of the size of the network is made for a counter-example.
    seen: Vec<u32>,
    stamp: u32,
}

impl<T: Target> Sweeper<'_, T> {
    fn failed_new(&self, n: u32) -> bool {
        self.fails.get(n as usize).copied().unwrap_or(false)
    }

    fn set_failed_new(&mut self, n: u32) {
        if n as usize >= self.fails.len() {
            self.fails.resize(n as usize + 1, false);
        }
        self.fails[n as usize] = true;
    }

    /// The inputs of the cone of `a` and `b` in the new network with their model values.
    fn cone_pattern(&mut self, a: u32, b: u32, model: &Model) -> Vec<(u32, bool)> {
        if self.seen.len() < self.nw.num_nodes() {
            self.seen.resize(self.nw.num_nodes(), 0);
        }
        self.stamp += 1;
        let stamp = self.stamp;
        let mut stack = vec![a, b];
        let mut out = Vec::new();
        while let Some(n) = stack.pop() {
            if std::mem::replace(&mut self.seen[n as usize], stamp) == stamp {
                continue;
            }
            match self.nw.gate(n) {
                Some((_, f)) => stack.extend(f.iter().map(|l| l.node())),
                None if n > 0 => {
                    let v = self.cnf.known(n).is_some_and(|v| model.value(v));
                    out.push((self.nw.input_index(n), v));
                }
                None => {}
            }
        }
        out.sort_unstable();
        out
    }

    /// `Cec4_ManSolveTwo`: the pair of new nodes `n0`, `n1` is equal up to `fcompl`, or not.
    fn solve_two(
        &mut self,
        mut n0: u32,
        mut n1: u32,
        fcompl: bool,
        job: &Job,
    ) -> Result<Pair, SweepError> {
        if n1 < n0 {
            std::mem::swap(&mut n0, &mut n1);
        }
        let limit = self.m.p.conflicts.map(|c| {
            if self.failed_new(n0) || self.failed_new(n1) {
                (c / 10).max(1)
            } else {
                c
            }
        });
        self.calls_since += 1;
        if self.calls_since > self.m.p.recycle_calls
            && self.cnf.num_used() > self.m.p.sat_vars
            && self.m.p.sat_vars > 0
        {
            self.cnf.reset();
            self.calls_since = 0;
            self.m.stats.recycled += 1;
        }
        let nw = &self.nw;
        let gate = |n: u32| nw.gate(n);
        self.m.stats.sat_calls += 1;
        match self.cnf.pair(&gate, n0, n1, fcompl, limit, job)? {
            PairResult::Cex(model) => Ok(self.counter_example(n0, n1, &model)),
            PairResult::Open => Ok(Pair::Open),
            PairResult::Proved => Ok(Pair::Proved),
        }
    }

    /// A counter-example becomes the next pattern; when the words are full the classes are
    /// split (`Cec4_ManSweepNode`).
    fn counter_example(&mut self, n0: u32, n1: u32, model: &Model) -> Pair {
        let pat = self.cone_pattern(n0, n1, model);
        self.m.stats.patterns += 1;
        self.m.pats += 1;
        let bit = self.m.pats;
        for (n, v) in pat {
            if self.m.input_bit(n, bit) != v {
                self.m.flip_input_bit(n, bit);
            }
        }
        self.m.dirty = true;
        if self.m.pats == 64 * self.m.sim.words() - 2 {
            self.m.simulate();
            self.m.pats = 0;
            self.m.clear_present();
        }
        Pair::Disproved
    }
}

/// SAT sweeping (ABC `&fraig -x`): the nodes proved equal, or equal to the constant, are merged.
/// The sweep runs on any [`Storage`], in place: the one copy of the port, run on an
/// `IncAig` or on the session of a Bit IR module ([`crate::BitNet`]). The first step is
/// `Abc_AigCleanup`; the gates (an XOR row is a gate here) are read through a
/// copy in plain arrays (`sweep::Snapshot`) that the simulation and the SAT queries
/// use, and the result is made in the body above the old gates ([`Edit::begin_rebuild`]), in
/// the tag and with the origin of the node each gate stands for. A proof merges a node with its
/// representative; nodes of another tag never merge. Every old node has an image, so an unread
/// pinned node and every role move to their images. The ids at the end are the order of a walk
/// from the outputs (`&put` makes the network of ABC in that order).
///
/// Serial: one solver and one generator, as in ABC; the memory is the copy, the
/// simulation rows and the solver, in proportion to the module.
///
/// # Errors
/// `KRN0002` or `KRN0003` of the job, or a network the simulation cannot hold. On an error the rebuild is undone
/// ([`Edit::abort_rebuild`]): the session is as
/// it was but for `Abc_AigCleanup`, the order of the reader lists of the outputs' drivers and the
/// ids of the dead gates the rebuild made.
pub fn fraig_in<S: Storage>(
    s: &mut S,
    p: &FraigParams,
    job: &Job,
) -> Result<SweepStats, SweepError> {
    rebuild_sweep(s, |snap, tgt, faults| sweep_into(snap, tgt, p, job, faults))
}

/// The shell of the sweeps in place: cleanup, the copy, the rebuild, the images, the roles and
/// the final numbering. `sweep` makes the new gates and returns the target, the literal of every
/// node of the copy, and the counts.
pub(crate) fn rebuild_sweep<S: Storage, R>(
    s: &mut S,
    sweep: impl FnOnce(&Dense, &mut InPlace<'_, S>, Faults) -> Result<(Vec<LocalLit>, R), SweepError>,
) -> Result<R, SweepError> {
    s.cleanup();
    if !s.aux().topo() {
        s.renumber();
    }
    let snap = Snapshot::of(s);
    let pins: Vec<u32> = s
        .pinned_nodes()
        .into_iter()
        .filter(|&p| s.is_live(p))
        .collect();
    let faults = s.aux().faults;
    let first = s.begin_rebuild();
    let swept = sweep(&snap.net, &mut InPlace { s, snap: &snap }, faults);
    let (val, stats) = match swept {
        Ok(done) => done,
        Err(e) => {
            // a job that stops, or a network the simulation cannot hold: the rebuild is undone
            s.abort_rebuild(first);
            return Err(e);
        }
    };
    let mut image: Vec<Option<LocalLit>> = vec![None; first as usize];
    for (k, &id) in snap.ids.iter().enumerate() {
        image[id as usize] = Some(val[k]);
    }
    s.finish_rebuild(first, &image, &pins);
    // `&put`: the network in the order of a walk from the outputs
    s.renumber();
    Ok(stats)
}

/// The sweep of `x` made in `nw`: the literal of every node of `x` in `nw`, with the counts.
/// `faults` are those of the tests (the sweeps read `sweep_unproved` and `sweep_encoder_shortens_clause`).
fn sweep_into<T: Target>(
    x: &Dense,
    nw: T,
    p: &FraigParams,
    job: &Job,
    faults: Faults,
) -> Result<(Vec<LocalLit>, SweepStats), SweepError> {
    let p = FraigParams {
        words: p.words.max(1),
        ..*p
    };
    let (n, n_in) = (x.num_nodes(), x.num_inputs());
    let mut man = Man::new(x, p)?;
    man.frozen_in_classes = faults.frozen_in_classes;
    let mut s = Sweeper {
        m: man,
        nw,
        cnf: Cnf::with_fault(faults.sweep_encoder_shortens_clause),
        calls_since: 0,
        fails: Vec::new(),
        seen: Vec::new(),
        stamp: 0,
    };
    s.m.simulation_stage(job)?;
    let phase: Vec<bool> = (0..n).map(|i| s.m.phase(i)).collect();
    let count = |f: &dyn Fn(u32) -> bool| {
        u32::try_from((0..n).filter(|&i| f(i)).count()).unwrap_or(u32::MAX)
    };
    s.m.stats.candidates = count(&|i| s.m.repr[i as usize] != NONE);
    s.m.stats.classes = count(&|i| s.m.repr[i as usize] == NONE && s.m.next[i as usize] != NONE);
    // The sweep, in node order.
    let mut val: Vec<LocalLit> = vec![LocalLit::FALSE; n as usize];
    for i in 0..n_in {
        val[i as usize + 1] = s.nw.input(i);
    }
    let tag = |i: u32| x.gate(i).map_or(0, |g| g.tag);
    for i in n_in + 1..n {
        if i.trailing_zeros() >= 14 {
            job.check()?;
        }
        let Some(g) = x.gate(i) else { continue };
        let a = val[g.fanins[0].node() as usize].not_if(g.fanins[0].is_compl());
        let b = val[g.fanins[1].node() as usize].not_if(g.fanins[1].is_compl());
        let v = s.nw.make(g.kind, a, b, g.tag, i);
        val[i as usize] = v;
        if let Some((_, f)) = s.nw.gate(v.node()) {
            let (f0, f1) = (f[0].node(), f[1].node());
            if s.failed_new(f0) || s.failed_new(f1) {
                s.set_failed_new(v.node());
            }
        }
        if s.m.repr[i as usize] == NONE {
            continue;
        }
        let Some(r) = s.m.find_repr(i) else { continue };
        if r != 0 && tag(r) != tag(i) {
            s.m.stats.tag_skipped += 1;
            continue;
        }
        let rel = phase[i as usize] ^ phase[r as usize];
        let rv = val[r as usize];
        if v.node() == rv.node() {
            s.m.proved[i as usize] = true;
            s.m.stats.structural += 1;
            continue;
        }
        let fcompl = v.is_compl() ^ rv.is_compl() ^ rel;
        let verdict = if faults.sweep_unproved {
            Pair::Proved
        } else {
            s.solve_two(rv.node(), v.node(), fcompl, job)?
        };
        match verdict {
            Pair::Proved => {
                s.m.proved[i as usize] = true;
                s.m.stats.proved += 1;
                val[i as usize] = rv.not_if(rel);
            }
            Pair::Disproved => s.m.stats.disproved += 1,
            Pair::Open => {
                s.m.stats.open += 1;
                s.m.failed[i as usize] = true;
                s.set_failed_new(v.node());
            }
        }
    }
    Ok((val, s.m.stats))
}
