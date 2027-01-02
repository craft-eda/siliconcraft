//! Which vertices the time borrowing of latches reaches.
//!
//! The first departures of a latch are the opening edge, and its borrow follows the arrival at
//! its data pin; the outputs of the latch (`Latch::outs`) read them, nothing else does. So a
//! vertex reads the borrow of a latch only if an output of that latch reaches it through arcs
//! that are neither cut nor checks. Three flags per vertex say where the data of latches
//! flows, over the arcs the levels count (`flows`; constant propagation may have disabled some,
//! so the flags are a superset of what is timed, and the flow has no cycle):
//!
//! - `from_q`: the vertex is an output of a latch or an arc of the flow leads to it from one;
//! - `to_any`: the vertex is the data pin of a latch or an arc of the flow leads from it to one;
//! - `to_fed`: the vertex is the data pin of a latch that `from_q` reaches, or an arc of the
//!   flow leads from it to such a pin.
//!
//! A latch whose data pin has no `from_q` is not fed: its departures are a function of the
//! arrivals at its data pin alone, which no borrow of a latch changes (`Timer::settle_fast`).
//! An edit that reaches no `to_fed` vertex does not change the rounds of a fed latch.
//!
//! The flags are built by a walk from the latches and kept by a topology edit by the local
//! rules below, level by level, stopping where a flag keeps its value (as the flag of constant
//! reach, `Timer::retie`). The work of an edit is the vertices it touches and the flags it
//! changes.

use std::collections::BTreeSet;

use craft_api::diag::Diagnostic;
use craft_kernel::Job;

use crate::checks::latch::Latch;
use crate::checks::{EndKind, Endpoint};
use crate::cons::clocks::BitSet;
use crate::graph::{ArcKind, Graph, NONE};
use crate::types::VertexId;

/// What the rules read: the graph and the endpoints.
pub(crate) struct Probe<'a> {
    /// The graph.
    pub(crate) g: &'a Graph,
    /// The endpoint of each vertex, or `NONE`.
    pub(crate) ep_of: &'a [u32],
    /// The endpoints.
    pub(crate) endpoints: &'a [Endpoint],
}

impl Probe<'_> {
    /// Whether `v` is the data pin of a latch.
    fn is_d(&self, v: u32) -> bool {
        self.ep_of
            .get(v as usize)
            .is_some_and(|&e| e != NONE && self.endpoints[e as usize].kind == EndKind::LatchD)
    }

    /// Whether arc `a` carries the data of a latch to the next vertex.
    fn flows(&self, a: usize) -> bool {
        // The arcs the levels count (`incr::edit::counts`): an arc that loop breaking disabled
        // carries no value, and without it the flow has no cycle, so the local rules are exact
        // in level order. An arc that constant propagation disabled still counts.
        !self.g.arcs.cut[a]
            && !matches!(self.g.arcs.kind[a], ArcKind::Check(_))
            && (!self.g.arcs.disabled[a]
                || u32::try_from(a).is_ok_and(|x| self.g.prop_off.binary_search(&x).is_ok()))
    }

    /// Whether `v` is the output of a data-to-output arc of a latch.
    fn is_q(&self, v: u32) -> bool {
        self.g.fanin.row(v as usize).iter().any(|a| {
            let ai = a.0 as usize;
            self.g.arcs.cut[ai]
                && matches!(self.g.arcs.kind[ai], ArcKind::Cell(_))
                && self.is_d(self.g.arcs.from[ai])
        })
    }

    /// The flag `from_q` of `v` by its rule, over the flags of its fan-in.
    fn reached_at(&self, set: &BitSet, v: u32) -> bool {
        self.is_q(v)
            || self.g.fanin.row(v as usize).iter().any(|a| {
                let ai = a.0 as usize;
                self.flows(ai) && set.contains(VertexId(self.g.arcs.from[ai]))
            })
    }

    /// Whether an arc of the flow leads from `v` to a vertex of `set`.
    fn leads_to(&self, set: &BitSet, v: u32) -> bool {
        self.g.fanout.row(v as usize).iter().any(|a| {
            let ai = a.0 as usize;
            self.flows(ai) && set.contains(VertexId(self.g.arcs.to[ai]))
        })
    }
}

/// The flags of the flow of latch data, by vertex.
#[derive(Clone, Debug, Default)]
pub(crate) struct LatchReach {
    /// Reached from the output of a latch.
    from_q: BitSet,
    /// Reaches the data pin of a latch.
    to_any: BitSet,
    /// Reaches the data pin of a latch that `from_q` reaches.
    to_fed: BitSet,
}

impl PartialEq for LatchReach {
    fn eq(&self, other: &Self) -> bool {
        self.from_q.same(&other.from_q)
            && self.to_any.same(&other.to_any)
            && self.to_fed.same(&other.to_fed)
    }
}

impl LatchReach {
    /// The flags of the graph of `p` with `latches`, by a walk from the outputs and one from
    /// the data pins. One walk over the cone of the latches, at a build.
    pub(crate) fn build(p: &Probe<'_>, latches: &[Latch]) -> Self {
        let nv = p.g.vertices();
        let mut r = LatchReach {
            from_q: BitSet::new(nv),
            to_any: BitSet::new(nv),
            to_fed: BitSet::new(nv),
        };
        let mut stack: Vec<u32> = Vec::new();
        for q in latches.iter().flat_map(|l| l.outs.iter().map(|q| q.0)) {
            if !r.from_q.contains(VertexId(q)) {
                r.from_q.insert(VertexId(q));
                stack.push(q);
            }
        }
        while let Some(v) = stack.pop() {
            for a in p.g.fanout.row(v as usize) {
                let ai = a.0 as usize;
                let to = p.g.arcs.to[ai];
                if p.flows(ai) && !r.from_q.contains(VertexId(to)) {
                    r.from_q.insert(VertexId(to));
                    stack.push(to);
                }
            }
        }
        let mut any: Vec<u32> = Vec::new();
        let mut fed: Vec<u32> = Vec::new();
        for l in latches {
            if !r.to_any.contains(l.d) {
                r.to_any.insert(l.d);
                any.push(l.d.0);
            }
            if r.from_q.contains(l.d) && !r.to_fed.contains(l.d) {
                r.to_fed.insert(l.d);
                fed.push(l.d.0);
            }
        }
        r.walk_back(p, true, any);
        r.walk_back(p, false, fed);
        r
    }

    /// Sets the flag (`any` or `fed`) on every vertex that an arc of the flow leads from to a
    /// vertex that holds it, from `stack`.
    fn walk_back(&mut self, p: &Probe<'_>, any: bool, mut stack: Vec<u32>) {
        let set = if any {
            &mut self.to_any
        } else {
            &mut self.to_fed
        };
        while let Some(v) = stack.pop() {
            for a in p.g.fanin.row(v as usize) {
                let ai = a.0 as usize;
                let from = p.g.arcs.from[ai];
                if p.flows(ai) && !set.contains(VertexId(from)) {
                    set.insert(VertexId(from));
                    stack.push(from);
                }
            }
        }
    }

    /// Whether `v` reaches the data pin of a latch that an output of a latch reaches.
    pub(crate) fn reaches_fed(&self, v: u32) -> bool {
        self.to_fed.contains(VertexId(v))
    }

    /// Whether `v` reaches the data pin of any latch.
    pub(crate) fn reaches_any(&self, v: u32) -> bool {
        self.to_any.contains(VertexId(v))
    }

    /// Whether an output of a latch reaches `v`.
    pub(crate) fn reached_by_latch(&self, v: u32) -> bool {
        self.from_q.contains(VertexId(v))
    }

    /// Makes room for `n` vertices.
    pub(crate) fn ensure(&mut self, n: usize) {
        self.from_q.ensure(n);
        self.to_any.ensure(n);
        self.to_fed.ensure(n);
    }

    /// The flags renamed by `old_of`, the old vertex of each new one (`NONE` for none).
    pub(crate) fn permuted(&self, old_of: &[u32]) -> Self {
        let pick = |s: &BitSet| {
            let mut out = BitSet::new(old_of.len());
            for (j, &o) in old_of.iter().enumerate() {
                if o != NONE && s.contains(VertexId(o)) {
                    out.insert(VertexId(u32::try_from(j).unwrap_or(NONE)));
                }
            }
            out
        };
        LatchReach {
            from_q: pick(&self.from_q),
            to_any: pick(&self.to_any),
            to_fed: pick(&self.to_fed),
        }
    }

    /// Computes the flags again after a topology edit: `gone` vertices leave, the flags of
    /// `fresh` vertices and of `fanin` (the vertices whose fan-in changed) follow their rule
    /// over the fan-in, those of `fresh` vertices and of the `drivers` of the touched nets
    /// (the vertices whose fan-out changed) over the fan-out, each by level and on as far as a
    /// flag changes. Returns the vertices visited.
    ///
    /// # Errors
    /// `KRN0002` or `KRN0003` from the job.
    pub(crate) fn update(
        &mut self,
        p: &Probe<'_>,
        edit: &Edit<'_>,
        job: &Job,
    ) -> Result<u64, Diagnostic> {
        self.ensure(p.g.vertices());
        for &v in edit.gone.iter().chain(edit.fresh) {
            for s in [&mut self.from_q, &mut self.to_any, &mut self.to_fed] {
                s.remove(VertexId(v));
            }
        }
        let live = |v: u32| p.g.is_live(v);
        let mut visits = 0;
        // The flag of the outputs of latches, over the fan-in, upward by level.
        let mut up: BTreeSet<(u32, u32)> = edit
            .fresh
            .iter()
            .copied()
            .chain(edit.fanin.iter().copied())
            .filter(|&v| live(v))
            .map(|v| (p.g.vlevel[v as usize], v))
            .collect();
        let mut down: BTreeSet<(u32, u32)> = BTreeSet::new();
        while let Some((l, v)) = up.pop_first() {
            if p.g.vlevel[v as usize] != l {
                continue;
            }
            job.charge(1)?;
            visits += 1;
            let new = p.reached_at(&self.from_q, v);
            if new == self.from_q.contains(VertexId(v)) {
                continue;
            }
            if new {
                self.from_q.insert(VertexId(v));
            } else {
                self.from_q.remove(VertexId(v));
            }
            if p.is_d(v) {
                // The data pin may have become fed or stopped being fed.
                down.insert((l, v));
            }
            for a in p.g.fanout.row(v as usize) {
                let ai = a.0 as usize;
                let to = p.g.arcs.to[ai];
                if p.flows(ai) && live(to) {
                    up.insert((p.g.vlevel[to as usize], to));
                }
            }
        }
        // The flags of the data pins and of what leads to them, over the fan-out, downward.
        for &v in edit.fresh.iter().chain(edit.drivers) {
            if live(v) {
                down.insert((p.g.vlevel[v as usize], v));
            }
        }
        while let Some((l, v)) = down.pop_last() {
            if p.g.vlevel[v as usize] != l {
                continue;
            }
            job.charge(1)?;
            visits += 1;
            let any = p.is_d(v) || p.leads_to(&self.to_any, v);
            let fed =
                (p.is_d(v) && self.from_q.contains(VertexId(v))) || p.leads_to(&self.to_fed, v);
            let same = any == self.to_any.contains(VertexId(v))
                && fed == self.to_fed.contains(VertexId(v));
            for (set, new) in [(&mut self.to_any, any), (&mut self.to_fed, fed)] {
                if new {
                    set.insert(VertexId(v));
                } else {
                    set.remove(VertexId(v));
                }
            }
            if same {
                continue;
            }
            for a in p.g.fanin.row(v as usize) {
                let ai = a.0 as usize;
                let from = p.g.arcs.from[ai];
                if p.flows(ai) && live(from) {
                    down.insert((p.g.vlevel[from as usize], from));
                }
            }
        }
        Ok(visits)
    }
}

/// What a topology edit touched, for [`LatchReach::update`].
pub(crate) struct Edit<'a> {
    /// The vertices of the removed cells.
    pub(crate) gone: &'a [u32],
    /// The new vertices.
    pub(crate) fresh: &'a [u32],
    /// The vertices whose fan-in changed.
    pub(crate) fanin: &'a BTreeSet<u32>,
    /// The drivers of the nets the edit touched.
    pub(crate) drivers: &'a [u32],
}
