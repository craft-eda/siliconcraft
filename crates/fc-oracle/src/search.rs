//! Breadth-first search of all reachable states, and the search of fair cycles.

use crate::model::Model;
use crate::{Limits, LiveVerdict, OracleError, Report, Verdict};
use fc_ts::Trace;
use std::collections::VecDeque;

/// One edge of an allowed cycle: the input, the state after, and which of the justice and
/// fairness literals of the system are true in the cycle.
#[derive(Clone, Copy)]
struct Edge {
    input: u32,
    to: u32,
    mask: u128,
}

pub(crate) struct Search<'a> {
    m: &'a Model,
    /// Per state: `None` if not reached, else (depth, parent state, input); a root has itself
    /// as parent.
    reached: Vec<Option<(u32, u32, u32)>>,
    inputs: u32,
    /// The bit of a justice or fairness literal in an edge mask: justice of property `k` at
    /// `just_bit[k][j]`, fairness at `fair_bit[j]`.
    just_bit: Vec<Vec<u32>>,
    fair_bit: Vec<u32>,
}

impl<'a> Search<'a> {
    pub(crate) fn run(m: &'a Model, limits: &Limits) -> Result<Report, OracleError> {
        // The hard caps hold whatever the limits say: `1 << 32` wraps.
        let max_state = limits.max_state_bits.min(crate::HARD_STATE_BITS);
        let max_input = limits.max_input_bits.min(crate::HARD_INPUT_BITS);
        if m.n_reg as u32 > max_state {
            return Err(OracleError::TooManyStateBits {
                bits: m.n_reg as u32,
                max: max_state,
            });
        }
        if m.n_in as u32 > max_input {
            return Err(OracleError::TooManyInputBits {
                bits: m.n_in as u32,
                max: max_input,
            });
        }
        let total: usize = m.justice.iter().map(Vec::len).sum::<usize>() + m.fairness.len();
        if !m.justice.is_empty() {
            if total > 128 {
                return Err(OracleError::TooManyLiveLits { lits: total as u32 });
            }
            let edges = 1u64 << (m.n_reg + m.n_in);
            if edges > limits.max_edges {
                return Err(OracleError::TooManyEdges {
                    edges,
                    max: limits.max_edges,
                });
            }
        }
        let mut next_bit = 0u32;
        let mut just_bit = Vec::new();
        for j in &m.justice {
            just_bit.push(
                j.iter()
                    .map(|_| {
                        next_bit += 1;
                        next_bit - 1
                    })
                    .collect(),
            );
        }
        let fair_bit = m
            .fairness
            .iter()
            .map(|_| {
                next_bit += 1;
                next_bit - 1
            })
            .collect();
        let mut s = Search {
            m,
            reached: vec![None; 1 << m.n_reg],
            inputs: 1 << m.n_in,
            just_bit,
            fair_bit,
        };
        Ok(s.go())
    }

    fn root_of(&self, mut s: u32) -> u32 {
        while let Some((_, p, _)) = self.reached[s as usize] {
            if p == s {
                break;
            }
            s = p;
        }
        s
    }

    /// The inputs of the path from a root to `s`, oldest first.
    fn prefix(&self, mut s: u32) -> Vec<u32> {
        let mut rev = Vec::new();
        while let Some((_, p, i)) = self.reached[s as usize] {
            if p == s {
                break;
            }
            rev.push(i);
            s = p;
        }
        rev.reverse();
        rev
    }

    fn bits(&self, s: u32) -> Vec<bool> {
        (0..self.m.n_reg).map(|r| s >> r & 1 == 1).collect()
    }

    fn row(&self, i: u32) -> Vec<bool> {
        (0..self.m.n_in).map(|b| i >> b & 1 == 1).collect()
    }

    fn trace(&self, root: u32, inputs: &[u32], loop_start: Option<usize>) -> Trace {
        Trace::full(
            self.bits(root),
            inputs.iter().map(|&i| self.row(i)).collect(),
            loop_start,
        )
    }

    fn edges(&self, s: u32, v: &mut Vec<bool>) -> Vec<Edge> {
        let mut out = Vec::new();
        for i in 0..self.inputs {
            self.m.frame(s, i, v);
            if !self.m.allowed(v) {
                continue;
            }
            let mut mask = 0u128;
            for (k, j) in self.m.justice.iter().enumerate() {
                for (x, &l) in j.iter().enumerate() {
                    if Model::val(v, l) {
                        mask |= 1 << self.just_bit[k][x];
                    }
                }
            }
            for (x, &l) in self.m.fairness.iter().enumerate() {
                if Model::val(v, l) {
                    mask |= 1 << self.fair_bit[x];
                }
            }
            out.push(Edge {
                input: i,
                to: self.m.next_state(v),
                mask,
            });
        }
        out
    }

    fn go(&mut self) -> Report {
        let m = self.m;
        let mut v = Vec::new();
        let mut first_fail: Vec<Option<(u32, u32, u32)>> = vec![None; m.bad.len()]; // (state, input, depth)
        let mut frontier: VecDeque<u32> = VecDeque::new();
        for s in m.initial_states() {
            self.reached[s as usize] = Some((0, s, 0));
            frontier.push_back(s);
        }
        let mut order = Vec::new();
        let mut any_allowed_at_zero = false;
        let mut dead_ends = 0u32;
        while let Some(s) = frontier.pop_front() {
            order.push(s);
            let depth = self.reached[s as usize].map_or(0, |r| r.0);
            let mut has_allowed = false;
            for i in 0..self.inputs {
                m.frame(s, i, &mut v);
                if !m.allowed(&v) {
                    continue;
                }
                has_allowed = true;
                for (k, &b) in m.bad.iter().enumerate() {
                    if first_fail[k].is_none() && Model::val(&v, b) {
                        first_fail[k] = Some((s, i, depth));
                    }
                }
                let n = m.next_state(&v);
                if self.reached[n as usize].is_none() {
                    self.reached[n as usize] = Some((depth + 1, s, i));
                    frontier.push_back(n);
                }
            }
            if depth == 0 && has_allowed {
                any_allowed_at_zero = true;
            }
            if !has_allowed {
                dead_ends += 1;
            }
        }
        let safety = first_fail
            .iter()
            .map(|f| match *f {
                None => Verdict::Holds,
                Some((s, i, depth)) => {
                    let mut inputs = self.prefix(s);
                    inputs.push(i);
                    Verdict::Fails {
                        depth: depth as usize,
                        trace: self.trace(self.root_of(s), &inputs, None),
                    }
                }
            })
            .collect();
        let liveness = if m.justice.is_empty() {
            Vec::new()
        } else {
            self.liveness(&order)
        };
        Report {
            safety,
            liveness,
            vacuous: !any_allowed_at_zero,
            reachable_states: order.len() as u32,
            dead_end_states: dead_ends,
        }
    }

    /// Strongly connected components of the reachable graph (Tarjan, iterative), then one
    /// lasso for each justice property that a component can serve.
    fn liveness(&self, reachable: &[u32]) -> Vec<LiveVerdict> {
        let n = self.reached.len();
        let mut v = Vec::new();
        let mut index = vec![u32::MAX; n];
        let mut low = vec![0u32; n];
        let mut on_stack = vec![false; n];
        let mut comp = vec![u32::MAX; n];
        let mut stack: Vec<u32> = Vec::new();
        let mut counter = 0u32;
        let mut ncomp = 0u32;
        for &root in reachable {
            if index[root as usize] != u32::MAX {
                continue;
            }
            let mut call: Vec<(u32, Vec<Edge>, usize)> = Vec::new();
            index[root as usize] = counter;
            low[root as usize] = counter;
            counter += 1;
            stack.push(root);
            on_stack[root as usize] = true;
            call.push((root, self.edges(root, &mut v), 0));
            while let Some((s, edges, pos)) = call.last_mut() {
                let s = *s;
                if let Some(e) = edges.get(*pos).copied() {
                    *pos += 1;
                    let t = e.to;
                    if index[t as usize] == u32::MAX {
                        index[t as usize] = counter;
                        low[t as usize] = counter;
                        counter += 1;
                        stack.push(t);
                        on_stack[t as usize] = true;
                        let es = self.edges(t, &mut v);
                        call.push((t, es, 0));
                    } else if on_stack[t as usize] {
                        low[s as usize] = low[s as usize].min(index[t as usize]);
                    }
                } else {
                    if low[s as usize] == index[s as usize] {
                        while let Some(x) = stack.pop() {
                            on_stack[x as usize] = false;
                            comp[x as usize] = ncomp;
                            if x == s {
                                break;
                            }
                        }
                        ncomp += 1;
                    }
                    call.pop();
                    if let Some((p, _, _)) = call.last() {
                        low[*p as usize] = low[*p as usize].min(low[s as usize]);
                    }
                }
            }
        }
        // Per component: the union of the masks of its inner edges, and whether it has one.
        let mut union = vec![0u128; ncomp as usize];
        let mut cyclic = vec![false; ncomp as usize];
        for &s in reachable {
            for e in self.edges(s, &mut v) {
                if comp[e.to as usize] == comp[s as usize] {
                    union[comp[s as usize] as usize] |= e.mask;
                    cyclic[comp[s as usize] as usize] = true;
                }
            }
        }
        let fair: u128 = self.fair_bit.iter().fold(0, |a, &b| a | 1 << b);
        (0..self.m.justice.len())
            .map(|k| {
                let need = self.just_bit[k].iter().fold(fair, |a, &b| a | 1 << b);
                let found = (0..ncomp as usize).find(|&c| cyclic[c] && union[c] & need == need);
                match found {
                    None => LiveVerdict::Holds,
                    Some(c) => self.lasso(&comp, c as u32, need),
                }
            })
            .collect()
    }

    fn lasso(&self, comp: &[u32], c: u32, need: u128) -> LiveVerdict {
        let mut v = Vec::new();
        let inside = |s: u32| comp[s as usize] == c;
        let members: Vec<u32> = (0..self.reached.len() as u32)
            .filter(|&s| self.reached[s as usize].is_some() && inside(s))
            .collect();
        let anchor = members[0];
        // One inner edge for each needed bit, or one inner edge at all.
        let mut picks: Vec<(u32, Edge)> = Vec::new();
        let mut covered = 0u128;
        for bit in 0..128u32 {
            if need >> bit & 1 == 0 || covered >> bit & 1 == 1 {
                continue;
            }
            'find: for &s in &members {
                for e in self.edges(s, &mut v) {
                    if inside(e.to) && e.mask >> bit & 1 == 1 {
                        covered |= e.mask;
                        picks.push((s, e));
                        break 'find;
                    }
                }
            }
        }
        if picks.is_empty() {
            'any: for &s in &members {
                for e in self.edges(s, &mut v) {
                    if inside(e.to) {
                        picks.push((s, e));
                        break 'any;
                    }
                }
            }
        }
        let mut prefix = self.prefix(anchor);
        let root = self.root_of(anchor);
        let loop_start = prefix.len();
        let mut at = anchor;
        for (src, e) in picks {
            prefix.extend(self.walk(&inside, at, src, &mut v));
            prefix.push(e.input);
            at = e.to;
        }
        prefix.extend(self.walk(&inside, at, anchor, &mut v));
        LiveVerdict::Fails {
            trace: self.trace(root, &prefix, Some(loop_start)),
        }
    }

    /// Inputs of a shortest path from `from` to `to` that stays inside a component.
    fn walk(
        &self,
        inside: &dyn Fn(u32) -> bool,
        from: u32,
        to: u32,
        v: &mut Vec<bool>,
    ) -> Vec<u32> {
        if from == to {
            return Vec::new();
        }
        let mut prev: Vec<Option<(u32, u32)>> = vec![None; self.reached.len()];
        let mut q = VecDeque::from([from]);
        prev[from as usize] = Some((from, 0));
        while let Some(s) = q.pop_front() {
            for e in self.edges(s, v) {
                if inside(e.to) && prev[e.to as usize].is_none() {
                    prev[e.to as usize] = Some((s, e.input));
                    if e.to == to {
                        let mut path = Vec::new();
                        let mut x = to;
                        while x != from {
                            let Some((p, i)) = prev[x as usize] else {
                                break;
                            };
                            path.push(i);
                            x = p;
                        }
                        path.reverse();
                        return path;
                    }
                    q.push_back(e.to);
                }
            }
        }
        Vec::new()
    }
}
