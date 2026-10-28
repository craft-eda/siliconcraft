//! Incremental updates: a timer follows the epochs of its database.
//!
//! [`Timer::sync`] reads what changed since the epoch of the timer (`Db::changes_since`) and
//! classifies it (`dirty::classify`). A rebuild makes the timer again from the snapshot. A
//! local update patches what the change touches (the arc models and pin records of a resized
//! instance, the loads and the wire model of the nets on changed pins) and marks the dirty
//! frontier: the vertices whose inputs changed. No value is computed then.
//!
//! The readers propagate from the frontier only as far as they need (the timer's own
//! formulation; see the design page `incremental-timing`). Vertex IDs follow the levels, so
//! the frontier is an ordered set of vertex IDs:
//!
//! - forward: the frontier vertices of the lowest level are computed in parallel (as in the
//!   full pass, `prop::fwd::eval`) and written at the barrier in vertex order. A vertex whose
//!   arrivals and slew are equal to the old ones bit for bit does not mark its fan-out (early
//!   stop). An arrival or slew query stops at the level of its vertex;
//! - endpoints: the required times the checks give are computed again where the endpoint
//!   changed;
//! - backward: from the highest level down, a vertex is computed again when an arc delay
//!   from it or a required time after it changed, with the same early stop. A required time
//!   or slack query stops at the level of its vertex.
//!
//! Every value is computed by the code of the full passes from the same inputs in the same
//! order, so after any sequence of edits the values are bit for bit those of a full update.
//! The tag slots of a vertex do not move: when the tags of a vertex change, the slots of the
//! whole array move and the tag IDs may change, so the timer runs a full update of the values
//! instead (`IncrStats::tag_changes`).

use std::collections::BTreeSet;

use sc_api::diag::Diagnostic;
use sc_db::{Db, Snapshot};
use sc_kernel::{Job, for_chunks_mut};

use crate::checks::flop::{CheckEnv, required_at};
use crate::checks::latch::{Seeds, behind, changed, initial};
use crate::codes::{CACHE_MISMATCH, INCR_MISMATCH};
use crate::delay::{ArcModel, DelayCalc, calc};
use crate::graph::{ArcKind, NONE, Values};
use crate::knobs::{TimingKnobs, WireKnobs};
use crate::prop::bwd::{carries_required, fanout_required, merge_req};
use crate::prop::fwd::{eval, id_row};
use crate::prop::wire::{WireIn, rebuild_nets};
use crate::prop::{Arr, VOut};
use crate::source::{PinKind, SrcPin};
use crate::timer::{Step, Timer, invariant, net_load};
use crate::types::{El, Rf, TagId, VertexId};
use crate::wire::steiner::Lut;

pub mod dirty;
#[cfg(test)]
pub(crate) mod tests;

use dirty::{Local, Plan, Rebuild, classify};

/// What the readers still have to propagate after a sync.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Pending {
    /// Vertices whose arrivals and slews must be computed again.
    pub(crate) fwd: BTreeSet<u32>,
    /// Endpoints whose check must be computed again.
    pub(crate) ends: BTreeSet<u32>,
    /// Vertices whose required times must be computed again.
    pub(crate) bwd: BTreeSet<u32>,
    /// The notes must be made again once everything is up to date.
    pub(crate) notes: bool,
    /// The time borrowing of latches must run again from the first departures (`checks::latch::initial`).
    pub(crate) latches: bool,
}

/// What the syncs and the incremental updates of a timer did. The counts of computed
/// vertices and endpoints are the work units they charged.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct IncrStats {
    /// Syncs that built the timer again.
    pub rebuilds: u64,
    /// Of those: the timer was bound to no database or to another one, or the change log did
    /// not reach back to its epoch.
    pub rebuilds_no_log: u64,
    /// Of those: the library set changed.
    pub rebuilds_library: u64,
    /// Of those: the constraints changed.
    pub rebuilds_constraints: u64,
    /// Of those: the flat netlist changed.
    pub rebuilds_topology: u64,
    /// Incremental updates that ran a full update of the values because the tags of a vertex
    /// changed.
    pub tag_changes: u64,
    /// Vertices the forward propagation computed.
    pub forward: u64,
    /// Endpoints whose check was computed.
    pub endpoints: u64,
    /// Vertices the backward propagation computed.
    pub backward: u64,
    /// Computed vertices whose values were the old ones bit for bit, so their neighbours were
    /// not marked.
    pub stopped: u64,
}

/// The bits of an array of values.
fn bits<const N: usize>(a: &[f64; N]) -> [u64; N] {
    a.map(f64::to_bits)
}

fn arr_bits(a: &Arr) -> [u64; 4] {
    [a[0][0], a[0][1], a[1][0], a[1][1]].map(f64::to_bits)
}

/// Whether two rows of endpoint requirements are equal bit for bit.
fn same_rows(a: &[(usize, Arr)], b: &[(usize, Arr)]) -> bool {
    a.len() == b.len()
        && a.iter()
            .zip(b)
            .all(|(x, y)| x.0 == y.0 && arr_bits(&x.1) == arr_bits(&y.1))
}

fn vid(v: usize) -> VertexId {
    VertexId(u32::try_from(v).unwrap_or(NONE))
}

impl Timer {
    /// A timer for the latest snapshot of `db`, bound to it: a later [`Timer::sync`] with
    /// the same database updates the timer in place.
    ///
    /// # Errors
    /// As [`Timer::new`].
    pub fn from_db(
        db: &Db,
        knobs: &TimingKnobs,
        wire: &WireKnobs,
        job: &Job,
    ) -> Result<(Timer, Vec<Diagnostic>), Diagnostic> {
        let snap = db.snapshot();
        let (mut t, diags) = Timer::new(&snap, knobs, wire, job)?;
        t.bound = Some((db.id(), snap.epoch));
        Ok((t, diags))
    }

    /// Brings the timer up to date with the latest snapshot of `db`.
    ///
    /// The timer builds everything again (graph, constraints, values) when it was not bound
    /// to `db` ([`Timer::from_db`] or an earlier sync), when the change log of `db` does not
    /// reach back to its epoch (compaction, a step boundary, a trimmed log), or when the
    /// library set, the constraints or the flat netlist changed. Otherwise it patches what
    /// the changes touch and marks the vertices to compute again; the readers then propagate
    /// lazily. One charge of `job` per marked vertex and net. With `timing.check_full` the
    /// update runs to the end at once and is compared with a full recompute.
    ///
    /// # Errors
    /// The errors of [`Timer::new`] on a rebuild; `TIM0401` when a changed net has a pin
    /// without a location under `timing.wire = steiner`; `TIM0601` and `TIM0602` from
    /// `timing.check_full`; `KRN0002` or `KRN0003` from the job. After an error the next sync
    /// builds again, and until then every reader returns the error.
    pub fn sync(&mut self, db: &Db, job: &Job) -> Result<(), Diagnostic> {
        let r = self.sync_inner(db, job);
        match &r {
            Ok(()) => self.failed = None,
            Err(e) => {
                self.failed = Some(e.clone());
                self.bound = None;
            }
        }
        r
    }

    fn sync_inner(&mut self, db: &Db, job: &Job) -> Result<(), Diagnostic> {
        let snap = db.snapshot();
        let since = self.bound.filter(|b| b.0 == db.id()).map(|b| b.1);
        if since == Some(snap.epoch) {
            return Ok(());
        }
        let changes = since.and_then(|e| db.changes_since(e));
        let plan = match (changes, self.src.as_netlist_mut()) {
            (Some(d), Some(nl)) => classify(nl.design(), &snap.design, &d, &self.lib),
            _ => Plan::Rebuild(Rebuild::NoLog),
        };
        self.bound = None;
        match plan {
            Plan::Rebuild(why) => {
                self.rebuild(&snap, job)?;
                match why {
                    Rebuild::NoLog => self.stats.rebuilds_no_log += 1,
                    Rebuild::Library => self.stats.rebuilds_library += 1,
                    Rebuild::Constraints => self.stats.rebuilds_constraints += 1,
                    Rebuild::Topology => self.stats.rebuilds_topology += 1,
                }
            }
            Plan::Local(local) => {
                self.apply(&snap, &local, job)?;
                if self.knobs.check_full {
                    self.update(job)?;
                    self.check_full(&snap, job)?;
                }
            }
        }
        self.bound = Some((db.id(), snap.epoch));
        Ok(())
    }

    /// Brings every value up to date: a full update when the state is stale, otherwise the
    /// propagation a sync left pending. One charge of `job` per level computed and pass,
    /// with the number of vertices or endpoints computed.
    ///
    /// # Errors
    /// `KRN0002` or `KRN0003` from the job; the errors of [`Timer::update_full`]; the error of
    /// the last sync when it failed.
    pub fn update(&mut self, job: &Job) -> Result<(), Diagnostic> {
        self.usable()?;
        if self.stale {
            return self.update_full(job);
        }
        self.forward_all(job)?;
        self.refresh_endpoints(job)?;
        self.backward_down_to(0, job)?;
        if self.pending.notes {
            self.make_notes();
            self.pending.notes = false;
        }
        Ok(())
    }

    /// Marks the load, the wire model and every vertex of every net, as a bulk placement
    /// change does, after the locations that the source gives changed.
    ///
    /// # Errors
    /// `TIM0401` for a net with a pin without a location under `timing.wire = steiner`.
    pub fn locations_changed(&mut self) -> Result<(), Diagnostic> {
        let all: Vec<u32> =
            (0..u32::try_from(self.graph.nets.driver.len()).unwrap_or(NONE)).collect();
        self.mark_nets(&all, BTreeSet::new(), BTreeSet::new())
    }

    /// What the syncs and incremental updates did so far.
    #[must_use]
    pub fn incr_stats(&self) -> IncrStats {
        self.stats
    }

    /// The level of vertex `v`.
    fn level_of(&self, v: u32) -> usize {
        self.graph
            .level_start
            .partition_point(|&s| s <= v)
            .saturating_sub(1)
    }

    /// The error of the last sync, when it failed: the state is then not of any epoch.
    fn usable(&self) -> Result<(), Diagnostic> {
        self.failed.clone().map_or(Ok(()), Err)
    }

    /// Brings the arrivals and slews up to the level of `v`.
    pub(crate) fn forward_to(&mut self, v: VertexId) -> Result<(), Diagnostic> {
        self.usable()?;
        if self.stale {
            return self.update_full(&Job::new(None));
        }
        if (v.0 as usize) >= self.graph.vertices() {
            return Ok(());
        }
        // The borrow of a latch reads arrivals at any level and sets outputs at level 0.
        if self.pending.latches && !self.latches.is_empty() {
            return self.forward_all(&Job::new(None));
        }
        let end = self.graph.level_range(self.level_of(v.0)).end;
        self.forward_until(end, &Job::new(None))
    }

    /// Brings the required times down to the level of `v`, and everything they read.
    pub(crate) fn backward_to(&mut self, v: VertexId) -> Result<(), Diagnostic> {
        self.usable()?;
        let job = Job::new(None);
        if self.stale {
            return self.update_full(&job);
        }
        self.forward_all(&job)?;
        self.refresh_endpoints(&job)?;
        if (v.0 as usize) >= self.graph.vertices() {
            return Ok(());
        }
        let start = self.graph.level_range(self.level_of(v.0)).start;
        self.backward_down_to(start, &job)
    }

    /// Computes the whole forward frontier and, after a change, the time borrowing of latches.
    fn forward_all(&mut self, job: &Job) -> Result<(), Diagnostic> {
        if self.pending.latches && !self.latches.is_empty() {
            self.settle_latches(job)
        } else {
            self.pending.latches = false;
            self.forward_until(u32::MAX, job)
        }
    }

    /// The time borrowing iteration of `checks::latch` over the incremental forward
    /// propagation. It starts from the first departures (`checks::latch::initial`), as a full update does, and runs the same rounds:
    /// a round propagates the frontier (the changes of the sync, then the outputs of the
    /// latches whose borrow changed) to the end, and `Timer::latch_step` decides on the next.
    /// The values after each round are those of a full forward pass with its borrows, so the
    /// rounds, the borrows and the final values are those of a full update, bit for bit.
    ///
    /// The flag that asks for the iteration is cleared only when it ends, so an error in a
    /// round (a spent job) leaves it set and the next update runs the iteration again from no
    /// borrow.
    fn settle_latches(&mut self, job: &Job) -> Result<(), Diagnostic> {
        let fulls = self.full_runs;
        let start = initial(
            &self.check_env_of(&self.tags, &self.vals),
            &self.latches,
            &self.endpoints,
        );
        self.reseed(start);
        self.unsettled.clear();
        self.clipped.clear();
        let mut untimed = Vec::new();
        let mut round = 0;
        loop {
            round += 1;
            self.forward_until(u32::MAX, job)?;
            if self.full_runs != fulls {
                // The tags changed and a full update ran the iteration itself.
                return Ok(());
            }
            match self.latch_step(&self.tags, &self.vals, round) {
                Step::Settled => break,
                Step::Round(next, clipped) => {
                    self.reseed(next);
                    self.clip_more(&clipped);
                }
                Step::Stop(unsettled) => {
                    untimed = behind(&self.graph, &self.latches, &unsettled, &self.ep_of);
                    self.unsettled = unsettled;
                    break;
                }
            }
        }
        // The endpoints that become or stop being not timed get their check again.
        let flipped: Vec<u32> = {
            let (a, b): (BTreeSet<u32>, BTreeSet<u32>) = (
                self.untimed.iter().copied().collect(),
                untimed.iter().copied().collect(),
            );
            a.symmetric_difference(&b).copied().collect()
        };
        self.pending.ends.extend(flipped);
        self.untimed = untimed;
        self.latch_rounds = round;
        self.pending.notes = true;
        self.pending.latches = false;
        Ok(())
    }

    /// Takes the borrows `next` and marks the outputs of the latches whose borrow changed.
    fn reseed(&mut self, next: Seeds) {
        let moved = changed(&self.seeds, &next);
        for l in &self.latches {
            if moved.binary_search(&l.d.0).is_ok() {
                self.pending.fwd.extend(l.outs.iter().map(|q| q.0));
            }
        }
        self.seeds = next;
    }

    /// Computes the forward frontier below vertex `end`, a level at a time.
    fn forward_until(&mut self, end: u32, job: &Job) -> Result<(), Diagnostic> {
        while let Some(&first) = self.pending.fwd.first() {
            if first >= end {
                break;
            }
            let range = self.graph.level_range(self.level_of(first));
            let verts: Vec<u32> = self
                .pending
                .fwd
                .range(range.start..range.end)
                .copied()
                .collect();
            // Charge before taking the vertices, so a spent budget loses no work.
            job.charge(verts.len() as u64)?;
            for v in &verts {
                self.pending.fwd.remove(v);
            }
            self.stats.forward += verts.len() as u64;
            let outs = {
                let env = self.env();
                eval(&env, &self.vals, &self.tags, &verts, self.grain)
            };
            // The slots of a vertex stay where they are only when its tags do.
            let mut rows = Vec::with_capacity(outs.len());
            for (&v, o) in verts.iter().zip(&outs) {
                let slots = self.slots(VertexId(v));
                match id_row(&self.tags, o) {
                    Some(row)
                        if row.len() == slots.len()
                            && row
                                .iter()
                                .zip(slots)
                                .all(|(r, s)| r.0 == self.vals.tag_slots[s]) =>
                    {
                        rows.push(row);
                    }
                    _ => {
                        self.stats.tag_changes += 1;
                        return self.update_full(job);
                    }
                }
            }
            for ((&v, o), row) in verts.iter().zip(outs).zip(rows) {
                self.place_forward(v, o, &row);
            }
        }
        Ok(())
    }

    /// Writes the result of vertex `v` and marks what it changed.
    fn place_forward(&mut self, v: u32, o: VOut, row: &[(TagId, Arr)]) {
        let vi = v as usize;
        let lo = self.vals.tag_off[vi] as usize;
        let mut changed = false;
        for (k, (_, arr)) in row.iter().enumerate() {
            for el in El::ALL {
                for rf in Rf::ALL {
                    let ix = Values::time_ix(lo + k, el, rf);
                    let x = arr[el.idx()][rf.idx()];
                    if self.vals.arrival[ix].to_bits() != x.to_bits() {
                        self.vals.arrival[ix] = x;
                        changed = true;
                    }
                }
            }
        }
        for el in El::ALL {
            for rf in Rf::ALL {
                let ix = Values::slew_ix(vi, el, rf);
                let x = o.slew[el.idx()][rf.idx()];
                if self.vals.slew[ix].to_bits() != x.to_bits() {
                    self.vals.slew[ix] = x;
                    changed = true;
                }
            }
        }
        for &(a, d) in &o.arcs {
            let ai = a as usize;
            if self.arc_delay[ai].map(|x| x.map(|y| y.map(f64::to_bits)))
                != d.map(|x| x.map(|y| y.map(f64::to_bits)))
            {
                self.arc_delay[ai] = d;
                // The required times of the start of the arc read its delay.
                if carries_required(&self.graph, ai) {
                    self.pending.bwd.insert(self.graph.arcs.from[ai]);
                }
            }
        }
        self.v_clamped[vi] = o.clamped;
        self.v_dropped[vi] = o.dropped_input;
        if o.fallbacks.is_empty() {
            self.v_fallbacks.remove(&v);
        } else {
            self.v_fallbacks.insert(v, o.fallbacks);
        }
        if !changed {
            self.stats.stopped += 1;
            return;
        }
        for &a in self.graph.fanout.row(vi) {
            let ai = a.0 as usize;
            if !self.graph.arcs.disabled[ai]
                && !matches!(self.graph.arcs.kind[ai], ArcKind::Check(_))
            {
                self.pending.fwd.insert(self.graph.arcs.to[ai]);
            }
        }
        if self.ep_of[vi] != NONE {
            self.pending.ends.insert(self.ep_of[vi]);
        }
    }

    /// Computes the checks of the marked endpoints again; a changed one marks its vertex for
    /// the backward propagation.
    fn refresh_endpoints(&mut self, job: &Job) -> Result<(), Diagnostic> {
        if self.pending.ends.is_empty() {
            return Ok(());
        }
        job.charge(self.pending.ends.len() as u64)?;
        let ends: Vec<u32> = std::mem::take(&mut self.pending.ends).into_iter().collect();
        self.stats.endpoints += ends.len() as u64;
        let rows: Vec<Vec<(usize, Arr)>> = {
            let ce = CheckEnv {
                graph: &self.graph,
                lib: &self.lib,
                calc: calc(self.mode) as &dyn DelayCalc,
                res: &self.res,
                clk: &self.clk,
                rel: &self.rel,
                tags: &self.tags,
                vals: &self.vals,
                out_delays: &self.out_delays,
            };
            let mut rows = vec![Vec::new(); ends.len()];
            for_chunks_mut(&mut rows, self.grain, |start, chunk| {
                for (k, r) in chunk.iter_mut().enumerate() {
                    *r = required_at(&ce, &self.endpoints[ends[start + k] as usize]);
                }
            });
            rows
        };
        for (e, mut row) in ends.into_iter().zip(rows) {
            let ei = e as usize;
            // An endpoint behind a latch whose borrow did not settle is not timed.
            if self.untimed.binary_search(&e).is_ok() {
                row.clear();
            }
            if !same_rows(&self.init[ei], &row) {
                self.init[ei] = row;
                self.pending.bwd.insert(self.endpoints[ei].vertex.0);
            }
        }
        Ok(())
    }

    /// Computes the backward frontier from the highest level down to vertex `lo`.
    fn backward_down_to(&mut self, lo: u32, job: &Job) -> Result<(), Diagnostic> {
        while let Some(&last) = self.pending.bwd.last() {
            if last < lo {
                break;
            }
            let range = self.graph.level_range(self.level_of(last));
            let verts: Vec<u32> = self
                .pending
                .bwd
                .range(range.start..range.end)
                .copied()
                .collect();
            job.charge(verts.len() as u64)?;
            for v in &verts {
                self.pending.bwd.remove(v);
            }
            self.stats.backward += verts.len() as u64;
            let mut outs: Vec<Vec<[f64; 4]>> = vec![Vec::new(); verts.len()];
            {
                let this = &*self;
                for_chunks_mut(&mut outs, self.grain, |start, chunk| {
                    for (k, o) in chunk.iter_mut().enumerate() {
                        *o = this.vertex_required(verts[start + k] as usize);
                    }
                });
            }
            for (&v, cells) in verts.iter().zip(outs) {
                let vi = v as usize;
                let lo_slot = self.vals.tag_off[vi] as usize;
                let mut changed = false;
                for (k, cell) in cells.iter().enumerate() {
                    let at = (lo_slot + k) * 4;
                    let old: [f64; 4] = [
                        self.vals.required[at],
                        self.vals.required[at + 1],
                        self.vals.required[at + 2],
                        self.vals.required[at + 3],
                    ];
                    if bits(&old) != bits(cell) {
                        self.vals.required[at..at + 4].copy_from_slice(cell);
                        changed = true;
                    }
                }
                if !changed {
                    self.stats.stopped += 1;
                    continue;
                }
                for &a in self.graph.fanin.row(vi) {
                    let ai = a.0 as usize;
                    if carries_required(&self.graph, ai) {
                        self.pending.bwd.insert(self.graph.arcs.from[ai]);
                    }
                }
            }
        }
        Ok(())
    }

    /// The required times of the slots of vertex `u` from its check and its fan-out, as the
    /// full backward pass finds them: the check first, then the fan-out in arc order.
    fn vertex_required(&self, u: usize) -> Vec<[f64; 4]> {
        let init = match self.ep_of[u] {
            NONE => None,
            e => self.init.get(e as usize),
        };
        let vals = &self.vals;
        (vals.tag_off[u] as usize..vals.tag_off[u + 1] as usize)
            .map(|slot| {
                let mut cell = [f64::NAN; 4];
                for (s, arr) in init.into_iter().flatten() {
                    if *s == slot {
                        for el in El::ALL {
                            for rf in Rf::ALL {
                                merge_req(
                                    el,
                                    &mut cell[el.idx() * 2 + rf.idx()],
                                    arr[el.idx()][rf.idx()],
                                );
                            }
                        }
                    }
                }
                fanout_required(
                    &self.graph,
                    crate::prop::exc::Stepper {
                        res: &self.res,
                        tags: &self.tags,
                    },
                    &vals.tag_off,
                    &vals.tag_slots,
                    &self.arc_delay,
                    u,
                    vals.tag_slots[slot],
                    |i| vals.required[i],
                    &mut cell,
                );
                cell
            })
            .collect()
    }

    /// Builds the timer again from `snap`, keeping its knobs and statistics.
    fn rebuild(&mut self, snap: &Snapshot, job: &Job) -> Result<(), Diagnostic> {
        let (t, _) = Timer::new(snap, &self.knobs, &self.wire_knobs, job)?;
        let stats = self.stats;
        *self = t;
        self.stats = stats;
        self.stats.rebuilds += 1;
        Ok(())
    }

    /// The vertices of the pins of instance `inst` in `snap`.
    fn inst_vertices(&self, snap: &Snapshot, inst: sc_core::id::InstId) -> Vec<u32> {
        snap.design
            .pins_of(inst)
            .into_iter()
            .filter_map(|p| self.graph.vertex(SrcPin(p.raw())))
            .collect()
    }

    /// The net vertex `v` is on, from the pin-to-net map of the design: a net without a
    /// driver or tied to a constant has no arc, and is found all the same.
    fn nets_of(&self, v: u32, out: &mut BTreeSet<u32>) {
        if let Some(n) = self
            .src
            .as_netlist()
            .and_then(|nl| nl.net_of(self.graph.vertex_src[v as usize]))
        {
            out.insert(n);
        }
    }

    /// Applies the changes of a local update and marks the frontier.
    fn apply(&mut self, snap: &Snapshot, local: &Local, job: &Job) -> Result<(), Diagnostic> {
        let nl = self
            .src
            .as_netlist_mut()
            .ok_or_else(|| invariant("a local update of a timer whose source is not a netlist"))?;
        nl.refresh(snap);
        let flat: Vec<u32> = local
            .nets
            .iter()
            .filter_map(|&n| nl.flat_net_of(n))
            .collect();
        let mut verts: BTreeSet<u32> = BTreeSet::new();
        let mut nets: BTreeSet<u32> = flat.into_iter().collect();
        let mut ends: BTreeSet<u32> = BTreeSet::new();
        for &(inst, old, new) in &local.resized {
            let (o, n) = (
                self.lib.cells[old.raw() as usize].arcs.start,
                self.lib.cells[new.raw() as usize].arcs.start,
            );
            for v in self.inst_vertices(snap, inst) {
                let vi = v as usize;
                self.info[vi].cell = Some(new);
                for &a in self.graph.fanin.row(vi) {
                    if let ArcKind::Cell(m) | ArcKind::Check(m) = self.graph.arcs.kind[a.0 as usize]
                        && let ArcModel::Lib(x) = self.graph.models[m as usize]
                    {
                        self.graph.models[m as usize] = ArcModel::Lib(x - o + n);
                    }
                }
                if self.ep_of[vi] != NONE {
                    ends.insert(self.ep_of[vi]);
                }
            }
        }
        for &inst in &local.insts {
            for v in self.inst_vertices(snap, inst) {
                verts.insert(v);
                self.nets_of(v, &mut nets);
            }
        }
        if local.floorplan {
            for v in 0..self.graph.vertices() {
                if matches!(
                    self.info[v].kind,
                    PinKind::InPort | PinKind::OutPort | PinKind::InOutPort
                ) {
                    self.nets_of(u32::try_from(v).unwrap_or(NONE), &mut nets);
                }
            }
        }
        if local.all_placement {
            nets.extend(0..u32::try_from(self.graph.nets.driver.len()).unwrap_or(NONE));
        }
        job.charge((verts.len() + nets.len()) as u64)?;
        let list: Vec<u32> = nets.into_iter().collect();
        self.mark_nets(&list, verts, ends)
    }

    /// Computes the loads and the wire models of `nets` (ascending) again and marks their
    /// pins, with `verts` and `ends`, as the frontier.
    fn mark_nets(
        &mut self,
        list: &[u32],
        mut verts: BTreeSet<u32>,
        ends: BTreeSet<u32>,
    ) -> Result<(), Diagnostic> {
        for &n in list {
            self.loads[n as usize] =
                net_load(&self.graph, &self.lib, &self.res, &self.info, n as usize);
            let driver = self.graph.nets.driver[n as usize];
            // A net of the ideal clock network has no wire model, and its pins have the ideal
            // clock arrival whatever the net: nothing on it changes.
            if driver != NONE && self.clk.is_ideal(VertexId(driver)) {
                continue;
            }
            if driver != NONE {
                verts.insert(driver);
            }
            verts.extend(self.graph.nets.sinks.row(n as usize).iter().copied());
        }
        if let (Some(mut model), Some(ctx)) = (self.wire.take(), self.wire_ctx) {
            let lut = Lut::load()?;
            let r = rebuild_nets(
                &WireIn {
                    graph: &self.graph,
                    lib: &self.lib,
                    clk: &self.clk,
                    info: &self.info,
                    res: &self.res,
                    src: &*self.src,
                    names: self.src.names(),
                    unit: &ctx.unit,
                    dbu_per_um: ctx.dbu_per_um,
                    knobs: ctx.knobs,
                    lut,
                },
                &mut model,
                list,
            );
            self.wire = Some(model);
            r?;
        }
        if !self.stale && (!verts.is_empty() || !ends.is_empty()) {
            self.pending.fwd.extend(verts);
            self.pending.ends.extend(ends);
            self.pending.notes = true;
            self.pending.latches = true;
        }
        Ok(())
    }

    /// Compares every value, arc delay and net cache with a full recompute of `snap`.
    fn check_full(&self, snap: &Snapshot, job: &Job) -> Result<(), Diagnostic> {
        let (mut fresh, _) = Timer::new(snap, &self.knobs, &self.wire_knobs, job)?;
        fresh.update_full(job)?;
        if let Some(m) = self.value_difference(&fresh) {
            return Err(Diagnostic::new(INCR_MISMATCH, m));
        }
        if let Some(m) = self.cache_difference(&fresh) {
            return Err(Diagnostic::new(CACHE_MISMATCH, m));
        }
        Ok(())
    }

    /// The first value that differs from `full`: the tags, then each vertex in order (its
    /// tags, arrivals, required times and slews), then the rounds of the latch iteration and
    /// the notes.
    fn value_difference(&self, full: &Timer) -> Option<String> {
        let both = |what: String, a: &dyn std::fmt::Debug, b: &dyn std::fmt::Debug| {
            Some(format!(
                "{what} is {a:?} incrementally and {b:?} in a full recompute"
            ))
        };
        if self.graph.vertices() != full.graph.vertices() {
            return both(
                "the number of vertices".to_owned(),
                &self.graph.vertices(),
                &full.graph.vertices(),
            );
        }
        for id in 0..self.tags.len().max(full.tags.len()) {
            let id = TagId(u32::try_from(id).unwrap_or(u32::MAX));
            if self.tags.get(id) != full.tags.get(id) {
                return both(
                    format!("tag {}", id.0),
                    &self.tags.get(id),
                    &full.tags.get(id),
                );
            }
        }
        for v in 0..self.graph.vertices() {
            let name = || format!("vertex `{}`", self.name(vid(v)));
            let (a, b) = (self.slots(vid(v)), full.slots(vid(v)));
            let (ta, tb) = (
                &self.vals.tag_slots[a.clone()],
                &full.vals.tag_slots[b.clone()],
            );
            if ta != tb {
                return both(format!("the tags of {}", name()), &ta, &tb);
            }
            for (k, (sa, sb)) in a.zip(b).enumerate() {
                for el in El::ALL {
                    for rf in Rf::ALL {
                        let (ia, ib) = (Values::time_ix(sa, el, rf), Values::time_ix(sb, el, rf));
                        for (what, xa, xb) in [
                            ("arrival", self.vals.arrival[ia], full.vals.arrival[ib]),
                            (
                                "required time",
                                self.vals.required[ia],
                                full.vals.required[ib],
                            ),
                        ] {
                            if xa.to_bits() != xb.to_bits() {
                                return both(
                                    format!(
                                        "the {what} of {} for tag {} ({el:?}, {rf:?})",
                                        name(),
                                        ta[k].0
                                    ),
                                    &xa,
                                    &xb,
                                );
                            }
                        }
                    }
                }
            }
            for el in El::ALL {
                for rf in Rf::ALL {
                    let i = Values::slew_ix(v, el, rf);
                    let (xa, xb) = (self.vals.slew[i], full.vals.slew[i]);
                    if xa.to_bits() != xb.to_bits() {
                        return both(format!("the slew of {} ({el:?}, {rf:?})", name()), &xa, &xb);
                    }
                }
            }
        }
        if self.latch_rounds != full.latch_rounds {
            return both(
                "the number of rounds of the latch iteration".to_owned(),
                &self.latch_rounds,
                &full.latch_rounds,
            );
        }
        let (na, nb): (Vec<String>, Vec<String>) = (
            self.notes.iter().map(|d| format!("{d:?}")).collect(),
            full.notes.iter().map(|d| format!("{d:?}")).collect(),
        );
        if na != nb {
            return both("the notes".to_owned(), &na, &nb);
        }
        None
    }

    /// The first cache entry that differs from `full`: each arc (its model and its delays),
    /// then each net (its load and its wire model).
    fn cache_difference(&self, full: &Timer) -> Option<String> {
        let both = |what: String, a: &dyn std::fmt::Debug, b: &dyn std::fmt::Debug| {
            Some(format!(
                "{what} is {a:?} in the cache and {b:?} when computed from scratch"
            ))
        };
        let g = &self.graph;
        for a in 0..g.arcs.len().min(full.graph.arcs.len()) {
            let name = || {
                format!(
                    "arc {a} from `{}` to `{}`",
                    self.name(VertexId(g.arcs.from[a])),
                    self.name(VertexId(g.arcs.to[a]))
                )
            };
            if let ArcKind::Cell(m) | ArcKind::Check(m) = g.arcs.kind[a] {
                let (ma, mb) = (g.models[m as usize], full.graph.models[m as usize]);
                if ma != mb {
                    return both(format!("the model of {}", name()), &ma, &mb);
                }
            }
            let (da, db) = (self.arc_delay[a], full.arc_delay[a]);
            if da.map(|x| x.map(|y| y.map(f64::to_bits)))
                != db.map(|x| x.map(|y| y.map(f64::to_bits)))
            {
                return both(format!("the delay of {}", name()), &da, &db);
            }
        }
        for n in 0..g.nets.driver.len() {
            let name = || format!("net `{}`", self.src.names().net(g.nets.name_id[n]));
            let (la, lb) = (
                format!("{:?}", self.loads[n]),
                format!("{:?}", full.loads[n]),
            );
            if la != lb {
                return both(format!("the load of {}", name()), &la, &lb);
            }
            if let (Some(wa), Some(wb)) = (&self.wire, &full.wire) {
                let (xa, xb) = (format!("{:?}", wa.nets[n]), format!("{:?}", wb.nets[n]));
                if xa != xb {
                    return both(format!("the wire model of {}", name()), &xa, &xb);
                }
            }
        }
        None
    }
}

#[cfg(test)]
impl Timer {
    /// Gives the first tag slot of vertex `v` another tag ID, so that the next computation of
    /// `v` finds other tags than its slots hold.
    pub(crate) fn corrupt_tag_slot(&mut self, v: VertexId) {
        let s = self.slots(v).start;
        let id = self.vals.tag_slots[s].0;
        self.vals.tag_slots[s] = TagId(u32::from(id == 0));
    }

    /// Adds 1 ps to every delay of arc `a`, as a stale cache entry would. With `read`, the
    /// start of the arc is marked for the backward propagation, which then reads the entry.
    pub(crate) fn corrupt_arc_delay(&mut self, a: usize, read: bool) {
        for x in self.arc_delay[a].iter_mut().flatten().flatten() {
            *x += 1.0;
        }
        if read {
            self.pending.bwd.insert(self.graph.arcs.from[a]);
        }
    }
}
