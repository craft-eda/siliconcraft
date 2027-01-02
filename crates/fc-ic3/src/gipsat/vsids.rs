//! The choice of the next decision: variable activity, a binary heap over it, and the bucket
//! queue that is used first.
//!
//! Source: `src/gipsat/vsids.rs` of rIC3 (BSD-3-Clause, see `LICENSE-RIC3`). A small call picks
//! its decisions from buckets (the rank of a variable in the heap of the variables that were
//! ever bumped gives its bucket); after 10 restarts the search goes over to the heap. The
//! heap of the bumped variables (`Activity::bucket_heap`) compares the activities that sit
//! next to it, so its methods take them as an argument and no pointer to the whole is needed.

use super::DagCnfSolver;
use super::cdb::CREF_NONE;
use super::lbool::Lbool;
use super::lit::{Lit, Var};
use super::utils::VarMap;

/// `pos` of a variable that is not in the heap.
const NOT_IN: u32 = u32::MAX;

#[derive(Clone)]
struct Pos(u32);

impl Default for Pos {
    fn default() -> Self {
        Pos(NOT_IN)
    }
}

#[derive(Default, Clone)]
pub(crate) struct BinaryHeap {
    heap: Vec<Var>,
    pos: VarMap<Pos>,
}

impl BinaryHeap {
    #[inline]
    fn extend_to(&mut self, var: Var) {
        self.pos.extend_to(var);
    }

    #[inline]
    pub(crate) fn clear(&mut self) {
        for &v in &self.heap {
            self.pos[v] = Pos(NOT_IN);
        }
        self.heap.clear();
    }

    #[inline]
    fn up(&mut self, v: Var, activity: &VarMap<f64>) {
        let mut idx = match self.pos[v].0 {
            NOT_IN => return,
            idx => idx as usize,
        };
        while idx != 0 {
            let pidx = (idx - 1) >> 1;
            if activity[self.heap[pidx]] >= activity[v] {
                break;
            }
            self.heap[idx] = self.heap[pidx];
            self.pos[self.heap[idx]] = Pos(idx as u32);
            idx = pidx;
        }
        self.heap[idx] = v;
        self.pos[v] = Pos(idx as u32);
    }

    #[inline]
    fn down(&mut self, mut idx: usize, activity: &VarMap<f64>) {
        let v = self.heap[idx];
        loop {
            let left = (idx << 1) + 1;
            if left >= self.heap.len() {
                break;
            }
            let right = left + 1;
            let child = if right < self.heap.len()
                && activity[self.heap[right]] > activity[self.heap[left]]
            {
                right
            } else {
                left
            };
            if activity[v] >= activity[self.heap[child]] {
                break;
            }
            self.heap[idx] = self.heap[child];
            self.pos[self.heap[idx]] = Pos(idx as u32);
            idx = child;
        }
        self.heap[idx] = v;
        self.pos[v] = Pos(idx as u32);
    }

    #[inline]
    fn push(&mut self, var: Var, activity: &VarMap<f64>) {
        if self.pos[var].0 != NOT_IN {
            return;
        }
        let idx = self.heap.len();
        self.heap.push(var);
        self.pos[var] = Pos(idx as u32);
        self.up(var, activity);
    }

    #[inline]
    fn pop(&mut self, activity: &VarMap<f64>) -> Option<Var> {
        if self.heap.is_empty() {
            return None;
        }
        let value = self.heap[0];
        self.heap[0] = self.heap[self.heap.len() - 1];
        self.pos[self.heap[0]] = Pos(0);
        self.pos[value] = Pos(NOT_IN);
        self.heap.pop();
        if self.heap.len() > 1 {
            self.down(0, activity);
        }
        Some(value)
    }
}

#[derive(Clone)]
pub(crate) struct Activity {
    activity: VarMap<f64>,
    act_inc: f64,
    bucket_heap: BinaryHeap,
    bucket_table: Vec<u32>,
}

impl Activity {
    #[inline]
    pub(crate) fn extend_to(&mut self, var: Var) {
        self.activity.extend_to(var);
        self.bucket_heap.extend_to(var);
    }

    #[inline]
    fn check(&mut self, var: Var) {
        if self.bucket_heap.pos[var].0 == NOT_IN {
            self.bucket_heap.push(var, &self.activity);
            let last = self.bucket_table.len() - 1;
            let b = last.bit_width();
            self.bucket_table[last] = b;
            self.bucket_table.push(b + 1);
        }
        debug_assert!(self.bucket_heap.pos[var].0 != NOT_IN);
    }

    #[inline]
    fn bucket(&self, var: Var) -> u32 {
        match self.bucket_heap.pos[var].0 {
            NOT_IN => self.bucket_table[self.bucket_table.len() - 1],
            b => self.bucket_table[b as usize],
        }
    }

    #[inline]
    fn bump(&mut self, var: Var) {
        self.activity[var] += self.act_inc;
        self.check(var);
        self.bucket_heap.up(var, &self.activity);
        if self.activity[var] > 1e100 {
            self.activity.iter_mut().for_each(|a| *a *= 1e-100);
            self.act_inc *= 1e-100;
        }
    }

    const DECAY: f64 = 0.95;

    #[inline]
    fn decay(&mut self) {
        self.act_inc *= 1.0 / Self::DECAY;
    }
}

impl Default for Activity {
    fn default() -> Self {
        Self {
            act_inc: 1.0,
            activity: VarMap::new(),
            bucket_heap: BinaryHeap::default(),
            bucket_table: vec![0],
        }
    }
}

#[derive(Clone)]
pub(crate) struct Vsids {
    activity: Activity,
    pub(crate) heap: BinaryHeap,
    pub(crate) bucket: Bucket,
    pub(crate) enable_bucket: bool,
}

impl Vsids {
    #[inline]
    pub(crate) fn extend_to(&mut self, var: Var) {
        self.heap.extend_to(var);
        self.activity.extend_to(var);
        self.bucket.extend_to(var);
    }

    #[inline]
    pub(crate) fn push(&mut self, var: Var) {
        if self.enable_bucket {
            return self.bucket.push(var, &self.activity);
        }
        self.heap.push(var, &self.activity.activity);
    }

    #[inline]
    fn pop(&mut self) -> Option<Var> {
        if self.enable_bucket {
            return self.bucket.pop();
        }
        self.heap.pop(&self.activity.activity)
    }

    #[inline]
    pub(crate) fn bump(&mut self, var: Var) {
        self.activity.bump(var);
        if !self.enable_bucket {
            self.heap.up(var, &self.activity.activity);
        }
        let last = self.activity.bucket_table[self.activity.bucket_table.len() - 1];
        self.bucket.extend_buckets(last as usize + 1);
    }

    #[inline]
    pub(crate) fn decay(&mut self) {
        self.activity.decay();
    }
}

impl Default for Vsids {
    fn default() -> Self {
        Self {
            activity: Activity::default(),
            heap: BinaryHeap::default(),
            bucket: Bucket::new(),
            enable_bucket: true,
        }
    }
}

#[derive(Clone)]
pub(crate) struct Bucket {
    buckets: Vec<Vec<Var>>,
    in_bucket: VarMap<bool>,
    head: usize,
}

impl Bucket {
    fn new() -> Self {
        let mut buckets = Vec::new();
        buckets.resize_with(10, Vec::new);
        Self {
            buckets,
            in_bucket: VarMap::new(),
            head: 0,
        }
    }

    #[inline]
    fn extend_to(&mut self, var: Var) {
        self.in_bucket.extend_to(var);
    }

    /// At least `size` buckets.
    #[inline]
    fn extend_buckets(&mut self, size: usize) {
        if self.buckets.len() <= size {
            self.buckets.resize_with(size, Vec::new);
        }
    }

    #[inline]
    fn push(&mut self, var: Var, activity: &Activity) {
        if self.in_bucket[var] {
            return;
        }
        let bucket = activity.bucket(var) as usize;
        if self.head > bucket {
            self.head = bucket;
        }
        self.buckets[bucket].push(var);
        self.in_bucket[var] = true;
    }

    #[inline]
    fn pop(&mut self) -> Option<Var> {
        while self.head < self.buckets.len() {
            if let Some(var) = self.buckets[self.head].pop() {
                self.in_bucket[var] = false;
                return Some(var);
            }
            self.head += 1;
        }
        None
    }

    #[inline]
    pub(crate) fn clear(&mut self) {
        while self.head < self.buckets.len() {
            while let Some(var) = self.buckets[self.head].pop() {
                self.in_bucket[var] = false;
            }
            self.head += 1;
        }
        for b in &mut self.buckets {
            b.clear();
        }
        self.head = 0;
    }
}

impl DagCnfSolver {
    /// Assigns the next variable of the queue that has no value. False when there is none.
    #[inline]
    pub(crate) fn decide(&mut self) -> bool {
        while let Some(decide) = self.vsids.pop() {
            if self.value.v(decide.lit()).is_none() {
                let polarity = if !self.cfg.phase_saving || self.phase_saving[decide].is_none() {
                    self.rng.chance(0.5)
                } else {
                    self.phase_saving[decide] != Lbool::FALSE
                };
                #[cfg(test)]
                let polarity = polarity ^ (self.mistake == super::tests::Mistake::PhaseOpposite);
                let decide = Lit::new(decide, polarity);
                self.pos_in_trail.push(self.trail.len() as u32);
                self.assign(decide, CREF_NONE);
                self.statistic.decisions += 1;
                return true;
            }
        }
        false
    }
}
