//! The renumbering of a timer in place: the graph takes the layout of a fresh build
//! (`Graph::renumber`), and every table of the timer that names or is indexed by a vertex
//! follows the permutation, so no value is computed again and no table is resolved, traced
//! or built again. The arcs keep their IDs and the nets their indices; the endpoints are
//! sorted by their new vertex as a build sorts them, and every table indexed by endpoint
//! follows. Lists that are sorted by vertex are sorted again.
//!
//! A sync renumbers when a topology edit takes the overflow past `timing.overflow_rebuild`
//! of the live vertices, and `Timer::update_full` when there is any overflow. Each level
//! grows by its new vertices that found no spare slot, so the next edits of a repair round
//! of the same shape find spare slots (the bound is stated at `Graph::renumber`). The work
//! is one pass over the slots of the old and the new layout, the arcs, the rows and the
//! tables of the constraints and the clock network, charged to the job by old slot, arc and
//! net before anything moves; it is amortised by the bound, since a renumbering empties the
//! overflow. A renumbering frees nothing: the arcs an edit dropped, the models of removed
//! cells and the tag append area stay (see the design page for their bound).
//!
//! Memory: the permutation (8 bytes per slot, both ways) while it runs, and one copy of the
//! array being permuted at a time.

use std::collections::{BTreeMap, BTreeSet};

use sc_api::diag::Diagnostic;
use sc_kernel::Job;

use crate::cons::clocks::BitSet;
use crate::cons::{DrcScope, PointSet, Target};
use crate::graph::NONE;
use crate::graph::renumber::renamed as to;
use crate::timer::{SPARE_INFO, Timer, invariant};
use crate::types::VertexId;

/// The new ID of vertex `v`.
fn vid(new_of: &[u32], v: VertexId) -> VertexId {
    VertexId(to(new_of, v.0))
}

/// `old` (one entry per old slot, `per` items each) in the new order `old_of`, `spare`
/// for a new spare slot.
fn permute<T: Copy>(old: &[T], old_of: &[u32], per: usize, spare: T) -> Vec<T> {
    let mut out = Vec::with_capacity(old_of.len() * per);
    for &o in old_of {
        let o = o as usize;
        match old.get(o * per..o * per + per) {
            Some(items) if o != NONE as usize => out.extend_from_slice(items),
            _ => out.extend(std::iter::repeat_n(spare, per)),
        }
    }
    out
}

/// The bits of `old` in the new order `old_of`.
fn permute_bits(old: &BitSet, old_of: &[u32]) -> BitSet {
    let mut out = BitSet::new(old_of.len());
    for (j, &o) in old_of.iter().enumerate() {
        if o != NONE && old.contains(VertexId(o)) {
            out.insert(VertexId(u32::try_from(j).unwrap_or(NONE)));
        }
    }
    out
}

/// The keys of `old` renamed.
fn rekey<V>(old: BTreeMap<u32, V>, new_of: &[u32]) -> BTreeMap<u32, V> {
    old.into_iter().map(|(k, v)| (to(new_of, k), v)).collect()
}

/// The pins of a set of points renamed and sorted.
fn point_set(p: &mut PointSet, new_of: &[u32]) {
    for v in p.pins.iter_mut().chain(p.cell_pins.iter_mut()) {
        *v = vid(new_of, *v);
    }
    p.pins.sort_unstable();
    p.cell_pins.sort_unstable();
    for (_, pins) in &mut p.objects {
        for v in pins {
            *v = vid(new_of, *v);
        }
    }
}

/// The vertex of a target renamed.
fn target(t: &mut Target, new_of: &[u32]) {
    if let Target::Pin(v) = t {
        *v = vid(new_of, *v);
    }
}

impl Timer {
    /// Whether the overflow of the graph passed `timing.overflow_rebuild` of the live
    /// vertices.
    pub(crate) fn overflow_passed(&self) -> bool {
        let over = self.graph.overflow_len();
        if over == 0 {
            return false;
        }
        #[allow(
            clippy::cast_precision_loss,
            reason = "vertex counts, compared as a fraction"
        )]
        let passed = over as f64 > self.knobs.overflow_rebuild * self.graph.live() as f64;
        passed
    }

    /// Renumbers the graph in place and every table of the timer with it (see the module
    /// comment). Counts the renumbering, the slots it passed and the slots it grew.
    ///
    /// # Errors
    /// `KRN0002` or `KRN0003` from the job, charged before anything moves; an invariant
    /// error when the new layout does not fit 32 bits (nothing moved).
    #[allow(
        clippy::too_many_lines,
        reason = "one step per table that names a vertex"
    )]
    pub(crate) fn renumber_in_place(&mut self, job: &Job) -> Result<(), Diagnostic> {
        let slots = self.graph.vertices();
        let eps = self.endpoints.len();
        let tables = std::iter::once(("constrained", self.constrained.len()))
            .chain(self.sv.iter().map(|st| ("init", st.init.len())));
        for (what, len) in tables {
            if len != eps && len != 0 {
                return Err(invariant(format!(
                    "the table `{what}` has {len} rows for {eps} endpoints"
                )));
            }
        }
        if self.ep_of.len() != slots {
            return Err(invariant(format!(
                "the endpoint index has {} rows for {slots} slots",
                self.ep_of.len()
            )));
        }
        job.charge((slots + self.graph.arcs.len() + self.graph.nets.driver.len()) as u64)?;
        let r = self
            .graph
            .renumber(self.knobs.level_spare)
            .ok_or_else(|| invariant("the renumbered graph does not fit 32 bits"))?;
        let (new_of, old_of) = (&r.new_of, &r.old_of);

        // Arrays indexed by vertex.
        self.info = permute(&self.info, old_of, 1, SPARE_INFO);
        self.drives = permute(&self.drives, old_of, 1, NONE);
        self.clk_reach = permute_bits(&self.clk_reach, old_of);
        self.tied = permute_bits(&self.tied, old_of);

        // The endpoints, sorted by their new vertex, and the tables indexed by endpoint.
        for e in &mut self.endpoints {
            e.vertex = vid(new_of, e.vertex);
        }
        let mut order: Vec<usize> = (0..self.endpoints.len()).collect();
        order.sort_by_key(|&i| self.endpoints[i].vertex);
        let ep_order = order.clone();
        let mut ep_new = vec![NONE; order.len()];
        for (j, &i) in order.iter().enumerate() {
            ep_new[i] = u32::try_from(j).unwrap_or(NONE);
        }
        let ep = |e: u32| ep_new.get(e as usize).copied().unwrap_or(NONE);
        let old_eps = std::mem::take(&mut self.endpoints);
        let mut old_eps: Vec<Option<_>> = old_eps.into_iter().map(Some).collect();
        self.endpoints = order.iter().filter_map(|&i| old_eps[i].take()).collect();
        if !self.constrained.is_empty() {
            self.constrained = order.iter().map(|&i| self.constrained[i]).collect();
        }
        self.ep_of = permute(&self.ep_of, old_of, 1, NONE)
            .into_iter()
            .map(|e| if e == NONE { NONE } else { ep(e) })
            .collect();
        // Latches and the state of their time borrowing.
        for l in &mut self.latches {
            l.d = vid(new_of, l.d);
            l.ep = ep(u32::try_from(l.ep).unwrap_or(NONE)) as usize;
            for o in &mut l.outs {
                *o = vid(new_of, *o);
            }
        }
        self.latch_ix = crate::incr::latch_fast::index(self.endpoints.len(), &self.latches);
        self.reach = self.reach.permuted(old_of);

        // The clock network, and the propagated clock values that follow the order of its
        // entries.
        for p in &mut self.clk.pins {
            p.0 = vid(new_of, p.0);
        }
        self.clk.pins.sort_unstable();
        let order = |list: &mut Vec<(VertexId, crate::types::ClockId, crate::types::Rf)>| {
            for p in list.iter_mut() {
                p.0 = vid(new_of, p.0);
            }
            let mut idx: Vec<usize> = (0..list.len()).collect();
            idx.sort_unstable_by_key(|&i| list[i]);
            *list = idx.iter().map(|&i| list[i]).collect();
            idx
        };
        let reach = order(&mut self.clk.reach);
        let starts = order(&mut self.clk.starts);
        // The state of every scenario: the arrays by vertex, the tables by endpoint, the
        // frontier and the propagated clock values.
        let remap = |set: &BTreeSet<(u32, u32)>| -> BTreeSet<(u32, u32)> {
            set.iter().map(|&(l, v)| (l, to(new_of, v))).collect()
        };
        for st in &mut self.sv {
            st.v_clamped = permute(&st.v_clamped, old_of, 1, 0);
            st.v_clamped_ideal = permute(&st.v_clamped_ideal, old_of, 1, 0);
            st.v_overload = permute(&st.v_overload, old_of, 1, 0);
            st.v_dropped = permute(&st.v_dropped, old_of, 1, false);
            st.vals.tag_lo = permute(&st.vals.tag_lo, old_of, 1, 0);
            st.vals.tag_hi = permute(&st.vals.tag_hi, old_of, 1, 0);
            st.vals.slew = permute(&st.vals.slew, old_of, 4, f64::NAN);
            st.v_fallbacks = rekey(std::mem::take(&mut st.v_fallbacks), new_of);
            st.figures.invalidate();
            if !st.init.is_empty() {
                let mut old_init: Vec<Option<_>> =
                    std::mem::take(&mut st.init).into_iter().map(Some).collect();
                st.init = ep_order
                    .iter()
                    .map(|&i| old_init[i].take().unwrap_or_default())
                    .collect();
            }
            for e in &mut st.untimed {
                *e = ep(*e);
            }
            st.untimed.sort_unstable();
            st.pending.ends = st.pending.ends.iter().map(|&e| ep(e)).collect();
            st.seeds = rekey(std::mem::take(&mut st.seeds), new_of);
            st.latch_trace = st.latch_trace.take().map(|t| t.rekeyed(new_of));
            let moved = st
                .latch_moved
                .get_mut()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            *moved = moved
                .iter()
                .map(|&v| to(new_of, v))
                .filter(|&v| v != NONE)
                .collect();
            st.latch_start = st.latch_start.iter().map(|&v| to(new_of, v)).collect();
            st.latch_seen = st.latch_seen.iter().map(|&v| to(new_of, v)).collect();
            for list in [&mut st.unsettled, &mut st.clipped] {
                for v in list.iter_mut() {
                    *v = to(new_of, *v);
                }
                list.sort_unstable();
            }
            // The frontier, by (level, vertex): the levels do not change.
            st.pending.fwd = remap(&st.pending.fwd);
            st.pending.arr_only = st.pending.arr_only.iter().map(|&v| to(new_of, v)).collect();
            st.pending.bwd = remap(&st.pending.bwd);
            let ct = &mut st.ct;
            let take = |v: &mut Vec<_>, idx: &[usize]| {
                if !v.is_empty() {
                    *v = idx.iter().map(|&i| v[i]).collect();
                }
            };
            take(&mut ct.lat, &reach);
            take(&mut ct.slew, &reach);
            take(&mut ct.st_lat, &starts);
            take(&mut ct.st_slew, &starts);
            if !ct.prop.is_empty() {
                ct.prop = reach.iter().map(|&i| ct.prop[i]).collect();
            }
            if !ct.st_prop.is_empty() {
                ct.st_prop = starts.iter().map(|&i| ct.st_prop[i]).collect();
            }
            ct.found = rekey(std::mem::take(&mut ct.found), new_of);
            ct.counted_by_data = rekey(std::mem::take(&mut ct.counted_by_data), new_of);
        }
        for v in &mut self.modes.pins {
            *v = vid(new_of, *v);
        }
        self.modes.pins.sort_unstable();
        self.clk.propagated = permute_bits(&self.clk.propagated, old_of);
        self.clk.members = permute_bits(&self.clk.members, old_of);
        self.clk.launches = permute_bits(&self.clk.launches, old_of);
        self.clk.ideal_net = permute_bits(&self.clk.ideal_net, old_of);

        // The resolved constraints.
        let res = &mut self.res;
        for (v, _) in &mut res.clock_sources {
            *v = vid(new_of, *v);
        }
        for s in &mut res.sense {
            s.vertex = vid(new_of, s.vertex);
        }
        for c in &mut res.clocks {
            for v in &mut c.sources {
                *v = vid(new_of, *v);
            }
            if let Some(g) = &mut c.generated {
                for v in &mut g.source {
                    *v = vid(new_of, *v);
                }
            }
        }
        // The I/O delays by direction and port, as a resolution gives them (a stable sort
        // keeps the order of the delays of one port), and the ranges of each port again.
        for d in &mut res.io_delays {
            d.port = vid(new_of, d.port);
            if let Some(p) = &mut d.ref_pin {
                *p = vid(new_of, *p);
            }
        }
        res.io_delays
            .sort_by_key(|d| (d.dir == sc_db::constraints::IoDir::Output, d.port));
        self.in_delays.clear();
        self.out_delays.clear();
        for (i, d) in res.io_delays.iter().enumerate() {
            let map = if d.dir == sc_db::constraints::IoDir::Input {
                &mut self.in_delays
            } else {
                &mut self.out_delays
            };
            map.entry(d.port)
                .and_modify(|r| r.end = i + 1)
                .or_insert(i..i + 1);
        }
        for p in &mut res.port_slew {
            p.port = vid(new_of, p.port);
        }
        res.port_slew.sort_by_key(|p| (p.port, p.rf, p.el));
        for p in &mut res.port_drive {
            p.port = vid(new_of, p.port);
        }
        res.port_drive.sort_by_key(|p| (p.port, p.rf, p.el));
        for (v, _) in &mut res.out_load {
            *v = vid(new_of, *v);
        }
        res.out_load.sort_by_key(|l| l.0);
        for u in &mut res.uncertainty.simple {
            target(&mut u.target, new_of);
        }
        for l in &mut res.latency {
            target(&mut l.target, new_of);
        }
        for t in &mut res.propagated {
            target(t, new_of);
        }
        for i in &mut res.ideal {
            i.vertex = vid(new_of, i.vertex);
        }
        for d in &mut res.drc {
            if let DrcScope::Pin(v) = &mut d.scope {
                *v = vid(new_of, *v);
            }
        }
        for x in &mut res.exceptions {
            point_set(&mut x.from, new_of);
            point_set(&mut x.to, new_of);
            for t in &mut x.through {
                point_set(t, new_of);
            }
        }
        res.exc_index.renumber(new_of, old_of);

        self.stats.renumbers += 1;
        self.stats.slots_renumbered += slots as u64;
        self.stats.slots_grown += r.grown;
        Ok(())
    }
}
