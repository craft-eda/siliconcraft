//! Incremental updates: a timer follows the epochs of its database.
//!
//! [`Timer::sync`] reads what changed since the epoch of the timer (`Db::changes_since`) and
//! classifies it (`dirty::classify`). A rebuild makes the timer again from the snapshot. A
//! local update patches what the change touches (the arc models and pin records of a resized
//! instance, the loads and the wire model of the nets on changed pins) and marks the dirty
//! frontier: the vertices whose inputs changed. No value is computed then.
//!
//! A topology edit (instances added or removed, pins connected otherwise) is patched into the
//! graph in place (`edit`): new vertices take spare slots of their level, levels are counted
//! again where they change, and a change that the patch cannot show to keep the clock
//! network, the resolved constraints and the endpoints builds again.
//!
//! The readers propagate from the frontier only as far as they need (the timer's own
//! formulation; see the design page `incremental-timing`). The frontier is an ordered set of
//! `(level, vertex)` pairs:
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
//! instead (`IncrStats::tag_changes`). A vertex with no slots (one a topology edit added) gets
//! its run in the append area; after a topology edit the tag IDs are checked against the
//! order a full update gives them (`Timer::tags_in_order`).

use std::collections::{BTreeMap, BTreeSet};

use craft_api::diag::Diagnostic;
use craft_db::{Db, PlacementView, Snapshot};
use craft_kernel::{Job, for_chunks_mut};

use crate::checks::flop::{CheckEnv, required_at};
use crate::checks::latch::{Seeds, behind, changed, initial};
use crate::codes::{CACHE_MISMATCH, GRAPH_MISMATCH, INCR_MISMATCH};
use crate::cons::Resolved;
use crate::cons::fault::fault;
use crate::delay::{ArcModel, DelayCalc, calc};
use crate::graph::{ArcKind, NONE, Values};
use crate::knobs::{TimingKnobs, WireKnobs};
use crate::para::{Estimator, Placed};
use crate::prop::bwd::{carries_required, fanout_required, merge_req};
use crate::prop::fwd::{eval_reusing, id_row, reusable};
use crate::prop::wire::request;
use crate::prop::{Arr, VOut};
use crate::source::netlist::NetlistSource;
use crate::source::{PinKind, SrcPin};
use crate::timer::{Step, Timer, Wires, invariant, net_load, same_generation};
use crate::types::{El, Rf, TagId, VertexId};
use sc_steiner::Lut;
use std::sync::Arc;

mod annot_sync;
pub(crate) use annot_sync::table_arc;
pub(crate) mod clock_diff;
pub mod cone;
#[cfg(test)]
mod cone_tests;
#[cfg(test)]
mod const_tests;
#[cfg(test)]
mod density_tests;
pub mod dirty;
pub(crate) mod edit;
#[cfg(test)]
mod forward_tests;
#[cfg(test)]
mod hier_tests;
pub(crate) mod latch_fast;
pub(crate) mod latch_reach;
#[cfg(test)]
mod local_tests;
pub(crate) mod patch_res;
#[cfg(test)]
pub(crate) mod patch_tests;
#[cfg(test)]
mod phase_tests;
pub(crate) mod renumber;
#[cfg(test)]
mod resolution_tests;
#[cfg(test)]
mod stage_tests;
#[cfg(test)]
mod stores_tests;
pub(crate) mod tag_levels;
#[cfg(test)]
pub(crate) mod tests;
pub mod why;
#[cfg(test)]
mod why_tests;

use dirty::{Local, Plan, Rebuild, classify};
use why::{FullCause, TopoSite};

/// What the readers still have to propagate after a sync.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Pending {
    /// Vertices whose arrivals and slews must be computed again, as `(level, vertex)`.
    pub(crate) fwd: BTreeSet<(u32, u32)>,
    /// The vertices of `fwd` whose fan-in changed in its arrivals alone (no slew, load or model
    /// of an arc that ends at them changed since their last computation): they reuse their stored
    /// arc delays and slew. Every other mark takes a vertex out of it, so it is a subset of `fwd`.
    pub(crate) arr_only: BTreeSet<u32>,
    /// Endpoints whose check must be computed again.
    pub(crate) ends: BTreeSet<u32>,
    /// Vertices whose required times must be computed again, as `(level, vertex)`.
    pub(crate) bwd: BTreeSet<(u32, u32)>,
    /// A topology edit moved levels or gave vertices new slots: once the forward propagation
    /// ends, the tag IDs must be checked against the order a full update gives them.
    pub(crate) tag_check: bool,
    /// The time borrowing of latches must run again from the first departures (`checks::latch::initial`).
    pub(crate) latches: bool,
}

/// The builds of timers with seeds (a top with cut blocks or a block with the times of the
/// other side), first builds and builds again on a sync, since the process began. A seeded
/// timer builds again on every sync, so the count is the cost of that rule; a reader takes its
/// own delta ([`seeded_rebuilds`]).
static SEEDED_REBUILDS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// The builds of seeded timers since the process began. Take it before and after a run and
/// subtract.
#[must_use]
pub fn seeded_rebuilds() -> u64 {
    SEEDED_REBUILDS.load(std::sync::atomic::Ordering::Relaxed)
}

/// Counts one build of a seeded timer.
pub(crate) fn note_seeded_build() {
    SEEDED_REBUILDS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
}

/// What the syncs and the incremental updates of a timer did. The counts of computed
/// vertices and endpoints are the work units they charged.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct IncrStats {
    /// Syncs that found the timer at the snapshot and the placement already and did nothing.
    pub syncs_current: u64,
    /// Syncs that built the timer again.
    pub rebuilds: u64,
    /// Of those: the timer was bound to no database or to another one, or the change log did
    /// not reach back to its epoch.
    pub rebuilds_no_log: u64,
    /// Of those: the library set changed.
    pub rebuilds_library: u64,
    /// Of those: the constraints changed.
    pub rebuilds_constraints: u64,
    /// Of those: the flat netlist changed in a way a topology edit does not patch.
    pub rebuilds_topology: u64,
    /// Of those: a topology edit touched a constant: a constant net, a pin with a case
    /// value or a net with such a pin, or it makes a net constant.
    pub rebuilds_constants: u64,
    /// Of those: a topology edit changed the clock network.
    pub rebuilds_clock_network: u64,
    /// Of those: a topology edit changed what the constraints resolve to, such as the pins of
    /// a `-through` list.
    pub rebuilds_resolution: u64,
    /// Renumberings of the graph in place (`incr::renumber`): a topology edit took the
    /// overflow past `timing.overflow_rebuild`, or a full update found overflow.
    pub renumbers: u64,
    /// The slots those renumberings passed over: the slots of the layouts they renumbered,
    /// their work.
    pub slots_renumbered: u64,
    /// The spare slots those renumberings added for the overflow, beyond
    /// `timing.level_spare`.
    pub slots_grown: u64,
    /// Syncs that patched a topology edit into the graph.
    pub topology: u64,
    /// Of those: the resolved constraints were kept without resolving them again, since no
    /// name, removed object or touched net of the edit is in the log of the queries.
    pub resolution_kept: u64,
    /// Syncs that patched a topology edit into the graph and then found that the edit hit the
    /// log of the queries of the resolved constraints, resolved them again on the patched
    /// graph and patched in what differs (`incr::patch_res`). A hit that builds the timer again
    /// is `rebuilds_resolution` instead.
    pub resolution_patched: u64,
    /// The vertices, endpoints and data pins of latches those patches marked.
    pub patch_marks: u64,
    /// Of those: the clock network was kept without a trace, since no pin of a touched net is
    /// a member of it or reaches a clock pin.
    pub clock_kept: u64,
    /// The pins of touched nets and removed cells the clock rule looked at.
    pub clock_pins_checked: u64,
    /// The vertices whose flag of constant reach a topology edit computed again.
    pub flags_recomputed: u64,
    /// The names of added and removed objects looked up in the log of the queries.
    pub resolution_names: u64,
    /// Topology edits that split or joined flat nets across the hierarchy.
    pub nets_rejoined: u64,
    /// Topology edits that added, took away or connected otherwise a port of a module below the
    /// top (a punch or its undo).
    pub ports_patched: u64,
    /// The flat nets numbered again because a split or join moved their place in the order:
    /// the old count of flat nets, once per such edit.
    pub nets_renumbered: u64,
    /// Vertices that got their tag slots in the append area.
    pub appended: u64,
    /// Incremental updates that ran a full update of the values because the tags of a vertex
    /// changed, or their IDs left the order a full update gives them.
    pub tag_changes: u64,
    /// Syncs that changed a net of the network of a propagated clock and so made the values
    /// of a scenario stale (once per sync, not per scenario): a read of a value then runs a full update, a read of the clock alone
    /// (`Timer::clock_pin_times_alone`) the clock pre-pass.
    pub clock_updates: u64,
    /// Refreshes of the clock times of a scenario that was not stale after such a sync
    /// (`incr::clock_diff`): the clock pre-pass ran again, the entries were compared with the
    /// old ones and the readers of the entries that changed were marked.
    pub clock_refreshes: u64,
    /// Syncs that changed the rows of the latency annotations (`incr::annot_sync`) and marked
    /// the readers of the pins.
    pub annot_updates: u64,
    /// The vertices and endpoints those syncs marked, summed over the scenarios.
    pub annot_marks: u64,
    /// The vertices and endpoints those refreshes marked, summed over the scenarios.
    pub clock_marks: u64,
    /// Refreshes that found the insertion delay of a generated clock or which clocks are
    /// propagated changed, and made the scenario stale instead (`FullCause::ClockInsertion`).
    pub clock_insertion: u64,
    /// Clock pre-passes run alone by `Timer::clock_pin_times_alone`, the data arrivals left
    /// stale.
    pub clock_passes: u64,
    /// Vertices the forward propagation computed.
    pub forward: u64,
    /// Of those, the vertices whose fan-in changed in its arrivals alone, which kept their slew
    /// and the stored delays of their arcs and computed their arrivals only.
    pub arrival_only: u64,
    /// Endpoints whose check was computed.
    pub endpoints: u64,
    /// Endpoints whose slack was read again for the worst and total negative slack and the
    /// violating endpoints (`Timer::wns_tns`); a build of those figures counts every endpoint.
    pub figures: u64,
    /// Vertices the backward propagation computed.
    pub backward: u64,
    /// Computed vertices whose values were the old ones bit for bit, so their neighbours were
    /// not marked.
    pub stopped: u64,
    /// Time borrowing iterations the incremental settle of latches took in place of the full
    /// one (`incr::latch_fast`).
    pub latch_fast: u64,
    /// Time borrowing iterations that ran in full: the settle of latches could not be kept.
    pub latch_fallback: u64,
    /// Full runs of the values by cause, indexed by `FullCause as usize` (`why::FullCause`):
    /// one count per call of the full update, by the first cause that applies.
    pub full_by_cause: [u64; FullCause::COUNT],
    /// Topology rebuilds by the site that asked for them, indexed by `TopoSite as usize`.
    pub topology_sites: [u64; TopoSite::COUNT],
    /// Topology edits that hit the log of the queries of the resolved constraints, patched or
    /// followed by a rebuild (`Rebuild::Resolution`): the resolution was resolved again on the
    /// patched graph and compared with the old one (`incr::patch_res`).
    pub resolution_hits: u64,
    /// Of those: the exceptions of the old and the new resolution have the same shape (count,
    /// kind, check, edge, order, place, `-through` lists, which lists are empty, clocks of `-to`).
    pub hit_shape_equal: u64,
    /// Of those: the clock tables are equal (clocks, their sources, latencies, uncertainty,
    /// propagated, groups, ideal sources and sense).
    pub hit_clocks_equal: u64,
    /// Of those: the port tables are equal (I/O delays, slews, driving cells and loads).
    pub hit_ports_equal: u64,
    /// Of those: the case analysis seeds are equal.
    pub hit_case_equal: u64,
    /// Of the hits: an object the edit adds or removes is found by a lookup of the log (its
    /// name matches a pattern and the guard holds). A hit may be of several kinds at once.
    pub hit_by_names: u64,
    /// Of the hits: an object the edit removes was returned by a lookup or is an anchor.
    pub hit_by_gone: u64,
    /// Of the hits: a net the edit touches was returned by a lookup.
    pub hit_by_net_found: u64,
    /// Of the hits: a net the edit touches was not returned by a lookup, but a query read its
    /// pins.
    pub hit_by_net_read: u64,
    /// Of the hits: a pin that moved or a cell the edit added or connected otherwise is an
    /// anchor of a query.
    pub hit_by_anchor: u64,
    /// Object specifications with a key that the resolutions of the hits evaluated (the first of
    /// each key in a walk), summed over the walks of each.
    pub specs_keyed_evaluated: u64,
    /// Specifications those resolutions answered from the memo of the walk.
    pub specs_replayed: u64,
    /// Specifications with no key (`-of_objects`, joined collections, clocks, registers, bare
    /// names), which are evaluated each time.
    pub specs_unkeyed: u64,
    /// Evaluated specifications whose result holds a hierarchy pin.
    pub specs_hier: u64,
    /// Vertices in the difference of the point sets that the edit made or removed, summed over
    /// the hits.
    pub hit_diff_fresh: u64,
    /// Vertices in the difference of the point sets that the edit did not make, summed over the
    /// hits.
    pub hit_diff_existing: u64,
    /// Hits whose difference holds an existing vertex with tag slots.
    pub hit_existing_slotted: u64,
    /// Rebuilds that came while the values were still stale from an earlier rebuild: no value
    /// was read between the two.
    pub rebuilds_before_read: u64,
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

/// The result of resolving the constraints again on the graph of a timer
/// ([`Timer::resolve_again`]).
pub(crate) struct Again {
    /// The seeds of the case analysis as `(vertex, value)`, sorted.
    pub case_pins: Vec<(VertexId, bool)>,
    /// The code and message of each diagnostic of the case analysis.
    pub case_notes: Vec<(String, String)>,
    pub res: Resolved,
    /// The diagnostics of the resolution, and of the trace of the clock network.
    pub res_diags: Vec<Diagnostic>,
    pub trace_diags: Vec<Diagnostic>,
    pub qlog: crate::cons::QueryLog,
    /// How the resolution answered the object specifications.
    pub specs: crate::cons::SpecCounts,
}

/// Constraints that do not resolve on the graph of a timer.
pub(crate) struct Failed {
    /// What failed, as the text of a `TIM0609`: the case analysis or the whole set, with its
    /// first message.
    pub what: String,
    /// The diagnostics of the case analysis, when it passed.
    pub case_notes: Option<Vec<(String, String)>>,
}

/// ` (message)` of the first diagnostic, or nothing.
fn first_message(ds: &[Diagnostic]) -> String {
    ds.first()
        .map_or(String::new(), |d| format!(" ({})", d.message))
}

impl Timer {
    /// A timer for the latest snapshot of `db` at the positions of `placement`, with its wire
    /// models from `para`, bound to all three: a later [`Timer::sync`] with the same database,
    /// placement and estimator updates the timer in place. `para` is synced first.
    ///
    /// # Errors
    /// As [`Timer::new_placed`] and [`Estimator::sync`].
    pub fn from_db(
        db: &Db,
        placement: &dyn PlacementView,
        para: &mut Estimator,
        knobs: &TimingKnobs,
        wire: &WireKnobs,
        job: &Job,
    ) -> Result<(Timer, Vec<Diagnostic>), Diagnostic> {
        Timer::from_db_buffered(db, placement, para, knobs, wire, None, job)
    }

    /// As [`Timer::from_db`], with the buffered-net model `buffered` (`from_db` has none).
    ///
    /// # Errors
    /// As [`Timer::from_db`].
    pub fn from_db_buffered(
        db: &Db,
        placement: &dyn PlacementView,
        para: &mut Estimator,
        knobs: &TimingKnobs,
        wire: &WireKnobs,
        buffered: Option<&crate::prop::wire::Buffered>,
        job: &Job,
    ) -> Result<(Timer, Vec<Diagnostic>), Diagnostic> {
        para.sync(db, placement, job)?;
        let snap = db.snapshot();
        let (mut t, diags) = Timer::new_placed(&snap, placement, para, knobs, wire, buffered, job)?;
        t.bound = Some((db.id(), snap.epoch));
        t.para_at = Some((para.id(), para.version()));
        t.para_bound = para.bound();
        t.place_at = Some((placement.id(), placement.version()));
        Ok((t, diags))
    }

    /// As [`Timer::from_db`] for the exchange of block port times ([`crate::boundary`]):
    /// `cut_blocks` keeps each instance of a block as a cell and `seeding` says what starts and
    /// ends at the cut pins or at the ports. A later [`Timer::sync`] builds again with the same
    /// seeding (the timer is not patched), and the seeding has the limits of
    /// [`Timer::new_seeded`].
    ///
    /// # Errors
    /// As [`Timer::new_seeded`] and [`Estimator::sync`].
    pub fn from_db_seeded(
        db: &Db,
        placement: &dyn PlacementView,
        para: &mut Estimator,
        knobs: &TimingKnobs,
        wire: &WireKnobs,
        (cut_blocks, seeding): (bool, crate::boundary::Seeding),
        job: &Job,
    ) -> Result<(Timer, Vec<Diagnostic>), Diagnostic> {
        para.sync(db, placement, job)?;
        let snap = db.snapshot();
        let (mut t, diags) = Timer::new_scoped_packed(
            &snap,
            placement,
            para,
            (knobs, wire, None),
            (false, crate::timer::ModeSel::Design),
            (None, cut_blocks, Some(seeding)),
            job,
        )?;
        t.bound = Some((db.id(), snap.epoch));
        t.para_at = Some((para.id(), para.version()));
        t.para_bound = para.bound();
        t.place_at = Some((placement.id(), placement.version()));
        Ok((t, diags))
    }

    /// Brings the timer up to date with the latest snapshot of `db`, the positions of
    /// `placement` and the wire models of `para`.
    ///
    /// The estimator is synced first ([`Estimator::sync`]: it only marks). The timer builds
    /// everything again (graph, constraints, values) when it was not bound to `db`
    /// ([`Timer::from_db`] or an earlier sync), when the change log of `db` does not reach back
    /// to its epoch (compaction, a step boundary, a trimmed log), or when the library set, the
    /// constraints or the flat netlist changed; the rebuild takes its configuration (knobs,
    /// `fanout_fallback`) from the timer and the models from `para`. Otherwise it patches what
    /// the changes touch, asks `para` for the models of the nets it marks and of the nets the
    /// estimator marked since its cursor (all nets, marked where the model changed, when the
    /// cursor is of another estimator or the estimator's log does not reach back), and marks
    /// the vertices to compute again; the readers then propagate lazily. A cursor matches only
    /// when ID and version both match, so a `place` with no commit is seen. One charge of `job`
    /// per marked vertex and net. With `timing.check_full` the update runs to the end at once
    /// and is compared with a fresh estimator and timer.
    ///
    /// # Errors
    /// The errors of [`Timer::new`] on a rebuild; `TIM0411` for a placement of another
    /// generation; `TIM0401` when a changed net has a pin without a location under
    /// `timing.wire = steiner`; `TIM0601`, `TIM0602` and `TIM0603` from `timing.check_full`;
    /// `TIM0106` for a new pin that is not a pin of its cell; `KRN0002` or `KRN0003` from the
    /// job. After an error the next sync builds again, and until then every reader returns the
    /// error.
    pub fn sync(
        &mut self,
        db: &Db,
        placement: &dyn PlacementView,
        para: &mut Estimator,
        job: &Job,
    ) -> Result<(), Diagnostic> {
        let r = self.sync_inner(db, placement, para, job);
        match &r {
            Ok(()) => self.failed = None,
            Err(e) => {
                self.failed = Some(e.clone());
                self.bound = None;
                self.para_at = None;
                self.place_at = None;
            }
        }
        r
    }

    fn sync_inner(
        &mut self,
        db: &Db,
        placement: &dyn PlacementView,
        para: &mut Estimator,
        job: &Job,
    ) -> Result<(), Diagnostic> {
        let snap = db.snapshot();
        same_generation(placement, &snap.design)?;
        self.density_made = false;
        para.sync(db, placement, job)?;
        // The stored parasitics of the new snapshot, before any net is asked for again.
        self.stored = snap
            .design
            .parasitics
            .iter()
            .find(|p| p.rc_corner == self.rc_corner)
            .cloned();
        if self.wire.is_none() && self.wire_ctx.is_none() && self.stored.is_some() {
            // `timing.wire = none` times a net with a stored network: the model starts empty
            // and the next refresh asks for every net.
            self.wire = Some(crate::para::WireModel {
                nets: vec![None; self.graph.nets.driver.len()],
                stored_only: true,
                ..crate::para::WireModel::default()
            });
            self.para_at = None;
        }
        let since = self.bound.filter(|b| b.0 == db.id()).map(|b| b.1);
        let para_now = (para.id(), para.version());
        if since == Some(snap.epoch) && (self.wire.is_none() || self.para_at == Some(para_now)) {
            // No model reads a position that changed: the estimator marked no net since the
            // timer's cursor (or there is no wire model), so the timer is at this placement.
            self.place_at = Some((placement.id(), placement.version()));
            self.stats.syncs_current += 1;
            return Ok(());
        }
        // A comparison pending from an earlier sync is of values this sync is about to move.
        for st in &mut self.sv {
            st.cone_check = None;
        }
        let changes = since.and_then(|e| db.changes_since(e));
        // The moves evaluated so far are compared with this sync, before it patches anything.
        let check = self.take_cone_check(&snap, changes.as_ref());
        let cone_stats = self.cone_stats;
        // The seeds name vertices of the graph the timer was built on: a timer with seeds
        // builds again.
        let changes = changes.filter(|_| self.seeding.is_none());
        let plan = match (changes, self.src.as_netlist_mut()) {
            (Some(d), Some(nl)) => {
                let reached = |m| nl.reaches(m);
                classify(
                    nl.design(),
                    &snap.design,
                    &d,
                    &self.sv[self.cur].lib,
                    &self.port_nets,
                    &reached,
                )
            }
            _ => Plan::Rebuild(Rebuild::NoLog),
        };
        self.bound = None;
        let why = match plan {
            Plan::Rebuild(why) => Some(why),
            Plan::Local(local) => {
                // The columns of a design are shared by `Arc`: this copy is a handle on the design
                // before the patch, not a copy of its rows.
                let before = (!local.ports.is_empty())
                    .then(|| self.src.as_netlist().map(|nl| nl.design().clone()))
                    .flatten();
                let why = self.apply(&snap, &local, placement, para, job)?;
                if let Some(old) = &before
                    && why.is_none()
                {
                    self.port_nets.patch(old, &snap.design, &local.ports);
                }
                if why.is_none() {
                    self.sync_annotations_for(&snap.design, &local, job)?;
                    self.refresh_para(placement, para, job)?;
                    // Before any value is read or compared: no reader sees clock times that are
                    // out of date while the values are not stale.
                    self.settle_clock_times(job)?;
                }
                if why.is_none() && self.knobs.check_full {
                    self.update(job)?;
                    self.stats.full_by_cause[FullCause::CheckFull as usize] += 1;
                    self.check_full(&snap, placement, para, job)?;
                }
                why
            }
        };
        if let Some(why) = why {
            self.rebuild(why, &snap, placement, para, job)?;
            match why {
                Rebuild::NoLog => self.stats.rebuilds_no_log += 1,
                Rebuild::Library => self.stats.rebuilds_library += 1,
                Rebuild::Constraints => self.stats.rebuilds_constraints += 1,
                Rebuild::Topology(site) => {
                    self.stats.rebuilds_topology += 1;
                    self.stats.topology_sites[site as usize] += 1;
                }
                Rebuild::Constants => self.stats.rebuilds_constants += 1,
                Rebuild::ClockNetwork => self.stats.rebuilds_clock_network += 1,
                Rebuild::Resolution => self.stats.rebuilds_resolution += 1,
            }
        }
        // A rebuild made the timer again: the statistic and the pending comparison go on.
        self.cone_stats = cone_stats;
        for (s, c) in check {
            if let Some(st) = self.sv.get_mut(s) {
                st.cone_check = Some(c);
            }
        }
        self.bound = Some((db.id(), snap.epoch));
        self.para_at = Some((para.id(), para.version()));
        self.para_bound = para.bound();
        self.place_at = Some((placement.id(), placement.version()));
        Ok(())
    }

    /// Asks `para` again for the models of the nets the estimator marked since the timer's
    /// cursor, and marks those nets. When the cursor is of another estimator, or the
    /// estimator's log does not reach back, every net is asked for and only the nets whose
    /// model changed (by bits) are marked.
    ///
    /// # Errors
    /// `TIM0401` for a net with a pin without a location; `KRN0002` or `KRN0003` from the job.
    fn refresh_para(
        &mut self,
        placement: &dyn PlacementView,
        para: &mut Estimator,
        job: &Job,
    ) -> Result<(), Diagnostic> {
        if self.wire.is_none() {
            return Ok(());
        }
        let marked = match self.para_at {
            Some((id, v)) if id == para.id() => para.dirty_since(v),
            _ => None,
        };
        let nl = self
            .src
            .as_netlist()
            .ok_or_else(|| invariant("a local update of a timer whose source is not a netlist"))?;
        if let Some(ds) = marked {
            let list: BTreeSet<u32> = ds.iter().filter_map(|&n| nl.flat_net_of(n)).collect();
            let mut list: Vec<u32> = list.into_iter().collect();
            if self.bulk_for_density(list.len()) {
                // The moves of a placement view that mark at least half of the nets: a bulk
                // change, as in `apply`.
                self.remake_density(placement)?;
                list = (0..u32::try_from(self.graph.nets.driver.len()).unwrap_or(NONE)).collect();
            }
            job.charge(list.len() as u64)?;
            return self.mark_nets(
                &list,
                BTreeSet::new(),
                &BTreeSet::new(),
                Some((placement, para)),
            );
        }
        let all: Vec<u32> =
            (0..u32::try_from(self.graph.nets.driver.len()).unwrap_or(NONE)).collect();
        job.charge(all.len() as u64)?;
        // Every net is asked for again (another estimator, another placement view, or a log
        // that does not reach back): they are built on the map of this placement.
        self.remake_density(placement)?;
        let Some(ctx) = self.wire_ctx.clone() else {
            return self.refresh_stored(placement, &all);
        };
        let lut = Lut::load()?;
        let (built, pieces) = request(
            &self.wire_in(&ctx, lut, Placed::of(placement)),
            para,
            &all,
            &self.bufnets,
        )?;
        let model = self
            .wire
            .as_mut()
            .ok_or_else(|| invariant("a wire context without a wire model"))?;
        let mut rows = crate::para::BufPiece::all(&pieces).peekable();
        let bufnets = &self.bufnets;
        let changed: Vec<u32> = all
            .iter()
            .zip(&built)
            .filter(|&(&n, b)| {
                let old = model.nets.get(n as usize).and_then(Option::as_ref);
                let wire = match (old, b) {
                    (None, None) => false,
                    (Some(a), Some((b, _))) => !(Arc::ptr_eq(a, b) || a.same_bits(b)),
                    _ => true,
                };
                let row = rows.next_if(|r| r.0 == n);
                let was = bufnets.get(n as usize).is_some();
                wire || match row {
                    Some((_, r, s)) => !bufnets.same(n as usize, r, s),
                    None => was,
                }
            })
            .map(|(&n, _)| n)
            .collect();
        drop(rows);
        model.set(&all, built);
        if self.buffered.is_some() {
            self.bufnets.install(all.len(), &pieces);
        }
        self.mark_nets(&changed, BTreeSet::new(), &BTreeSet::new(), None)
    }

    /// The stored models of `list` (ascending) of a timer with `timing.wire = none`, at the
    /// positions of `placement`, and the nets whose stored network is not usable.
    fn stored_wire(
        &self,
        placement: &dyn PlacementView,
        list: &[u32],
    ) -> (crate::para::estimator::Models, Vec<u32>) {
        crate::prop::wire::stored_models(
            &crate::prop::wire::SpecIn {
                graph: &self.graph,
                lib: &self.sv[self.cur].lib,
                clk: &self.clk,
                info: &self.info,
                res: &self.res,
                src: &*self.src,
                at: Placed::of(placement),
                names: self.src.names(),
                stored: self.stored.as_deref(),
            },
            list,
        )
    }

    /// As the full refresh of [`Timer::refresh_para`] for a timer that times only the stored
    /// networks (`timing.wire = none`): the models of `all` are built again and the nets whose
    /// model changed (by bits) are marked.
    fn refresh_stored(
        &mut self,
        placement: &dyn PlacementView,
        all: &[u32],
    ) -> Result<(), Diagnostic> {
        let (built, unusable) = self.stored_wire(placement, all);
        let Some(model) = self.wire.as_mut() else {
            return Ok(());
        };
        let changed: Vec<u32> = all
            .iter()
            .zip(&built)
            .filter(|&(&n, b)| {
                let old = model.nets.get(n as usize).and_then(Option::as_ref);
                match (old, b) {
                    (None, None) => false,
                    (Some(a), Some((b, _))) => !(Arc::ptr_eq(a, b) || a.same_bits(b)),
                    _ => true,
                }
            })
            .map(|(&n, _)| n)
            .collect();
        model.set(all, built);
        model.add_unusable(&unusable);
        self.rebuild_rows_without_wire(all, true, true)?;
        self.mark_nets(&changed, BTreeSet::new(), &BTreeSet::new(), None)
    }

    /// Brings every value up to date: a full update when the state is stale, otherwise the
    /// propagation a sync left pending. One charge of `job` per level computed and pass,
    /// with the number of vertices or endpoints computed.
    ///
    /// # Errors
    /// `KRN0002` or `KRN0003` from the job; the errors of [`Timer::update_full`]; the error of
    /// the last sync when it failed.
    pub fn update(&mut self, job: &Job) -> Result<(), Diagnostic> {
        let all: Vec<usize> = (0..self.sv.len()).collect();
        self.update_scenarios(&all, job)
    }

    /// The propagation a sync left pending in the scenario in place: the forward frontier,
    /// the endpoints and the backward frontier. The notes stay pending until they are read
    /// ([`Timer::settle_notes`]): they walk every endpoint, and an update costs its edit.
    pub(crate) fn update_pending(&mut self, job: &Job) -> Result<(), Diagnostic> {
        self.forward_all(job)?;
        self.refresh_endpoints(job)?;
        self.backward_down_to(0, job)
    }

    /// Brings the arrivals and slews to the end of the forward frontier and the time borrowing
    /// of latches, and stops there: no required time and no endpoint check is computed, so the
    /// backward frontier stays pending for [`Timer::update`]. The design-rule check and the
    /// repair queries (`net_limits`, `net_stage`) read nothing else. A stale timer runs a full
    /// update of the values.
    ///
    /// A latch makes the forward pass run to the end on every call after a change, since its
    /// borrow reads arrivals at any level.
    ///
    /// # Errors
    /// `KRN0002` or `KRN0003` from the job; the errors of [`Timer::update_full`]; the error of
    /// the last sync when it failed.
    pub fn forward_ready(&mut self, job: &Job) -> Result<(), Diagnostic> {
        self.usable()?;
        let stale: Vec<usize> = (0..self.sv.len()).filter(|&s| self.sv[s].stale).collect();
        if !stale.is_empty() {
            self.update_values_of(&stale, job)?;
        }
        if self.partial {
            // The frontier past the level of `bring_partial` stays pending.
            for st in &mut self.sv {
                st.clock_unread = false;
            }
            return Ok(());
        }
        for s in 0..self.sv.len() {
            if !stale.contains(&s) {
                self.at(s, |t| t.forward_all(job))?;
            }
        }
        Ok(())
    }

    /// Brings arrivals and slews up to date strictly below topological level `end` and marks the
    /// timer partial ([`Timer::is_partial`]) so forward frontier work at or above `end` stays
    /// pending until [`Timer::end_partial`]; runs the full forward pass when latches are present or
    /// `end == u32::MAX`.
    ///
    /// # Errors
    /// `KRN0002` or `KRN0003` from the job; the errors of [`Timer::update_full`]; the error of
    /// the last sync when it failed.
    pub fn forward_partial_until(&mut self, end: u32, job: &Job) -> Result<(), Diagnostic> {
        self.usable()?;
        let stale: Vec<usize> = (0..self.sv.len()).filter(|&s| self.sv[s].stale).collect();
        if !stale.is_empty() {
            self.update_values_of(&stale, job)?;
        }
        if !self.latches.is_empty() || end == u32::MAX {
            self.partial = false;
            if self.overflow_passed() {
                self.renumber_in_place(job)?;
            }
            for s in 0..self.sv.len() {
                if !stale.contains(&s) {
                    self.at(s, |t| t.forward_all(job))?;
                }
            }
            return Ok(());
        }
        if stale.len() == self.sv.len() {
            self.partial = false;
            return Ok(());
        }
        for s in 0..self.sv.len() {
            if !stale.contains(&s) {
                self.at(s, |t| {
                    t.sv[t.cur].pending.latches = false;
                    t.forward_until(end, job)
                })?;
            }
        }
        self.partial = true;
        Ok(())
    }

    /// The values the stage of an edit needs, and no more: the vertices of the stages between
    /// `starts` (the drivers of the nets an edit changed) and `stops` (the sinks of those nets)
    /// that are pending, `beyond` hops of the fan-out past the stops included (the arcs of the
    /// cells the sinks drive read the new slews), then the required times down to the level `lo`. The rest of the forward
    /// frontier stays pending, so the arrivals, slews and delays downstream of an edited stage
    /// are those of an earlier state (the slew change below the stage does not reach them), the
    /// borrow of latches and the check of the tag IDs are not run, and a required time reads the
    /// stored delays. This is a departure from the bit-for-bit rule of the incremental update for
    /// a caller that edits from the last level to the first (`rebuffer`): the values it reads
    /// are the same where nothing downstream of the edit has changed. [`Timer::forward_ready`]
    /// and the readiness of the design-rule check leave the frontier pending until
    /// [`Timer::end_partial`]. A stale timer is updated in full.
    ///
    /// # Errors
    /// `KRN0002` or `KRN0003` from the job; the errors of [`Timer::update_full`].
    pub fn bring_partial(
        &mut self,
        starts: &[VertexId],
        stops: &[VertexId],
        beyond: u32,
        lo: u32,
        job: &Job,
    ) -> Result<(), Diagnostic> {
        self.usable()?;
        let stale: Vec<usize> = (0..self.sv.len()).filter(|&s| self.sv[s].stale).collect();
        if !stale.is_empty() {
            self.update_values_of(&stale, job)?;
        }
        for s in 0..self.sv.len() {
            if stale.contains(&s) {
                continue;
            }
            self.at(s, |t| {
                t.forward_stage(starts, stops, beyond, job)?;
                t.backward_down_to(lo, job)
            })?;
        }
        self.partial = true;
        Ok(())
    }

    /// Ends the partial mode: the whole forward frontier and the pending checks are brought up
    /// to date, as [`Timer::forward_ready`] does outside it.
    ///
    /// # Errors
    /// As [`Timer::forward_ready`].
    pub fn end_partial(&mut self, job: &Job) -> Result<(), Diagnostic> {
        self.usable()?;
        self.partial = false;
        if self.overflow_passed() {
            self.renumber_in_place(job)?;
        }
        self.forward_ready(job)
    }

    /// Whether the timer is in the partial mode of [`Timer::bring_partial`]: part of the forward
    /// frontier is pending on purpose, until [`Timer::end_partial`].
    #[must_use]
    pub fn is_partial(&self) -> bool {
        self.partial
    }

    /// Whether some arrival or slew is not up to date in some scenario: the timer is stale or
    /// failed, or the forward frontier, the borrow of latches or the check of the tag IDs is
    /// pending.
    #[must_use]
    pub fn forward_pending(&self) -> bool {
        self.failed.is_some() || (0..self.sv.len()).any(|s| self.forward_pending_in(s))
    }

    /// As [`Timer::forward_pending`] for scenario `s` alone. The `&self` readers of arrivals
    /// and slews assert that this is false for the scenario of the cursor.
    #[must_use]
    pub(crate) fn forward_pending_in(&self, s: usize) -> bool {
        let st = &self.sv[s];
        if self.partial {
            return self.failed.is_some() || st.stale;
        }
        self.failed.is_some()
            || st.stale
            || st.clock_times == crate::timer::ClockTimesState::OutOfDate
            || !st.pending.fwd.is_empty()
            || st.pending.tag_check
            || (st.pending.latches && !self.latches.is_empty())
    }

    /// Whether any value (arrival, slew, endpoint check or required time) is not up to date.
    #[must_use]
    pub fn values_pending(&self) -> bool {
        (0..self.sv.len()).any(|s| self.values_pending_in(s))
    }

    /// As [`Timer::values_pending`] for scenario `s` alone. `Timer::timing_ready` asserts that
    /// this is false for the scenario of the view when it makes it.
    #[must_use]
    pub(crate) fn values_pending_in(&self, s: usize) -> bool {
        self.forward_pending_in(s)
            || !self.sv[s].pending.ends.is_empty()
            || !self.sv[s].pending.bwd.is_empty()
    }

    /// Marks the load, the wire model and every vertex of every net, as a bulk placement
    /// change does, after the locations that the source gives changed; the models come from
    /// `para` at the positions of `placement`.
    ///
    /// # Errors
    /// `TIM0401` for a net with a pin without a location under `timing.wire = steiner`.
    pub fn locations_changed(
        &mut self,
        placement: &dyn PlacementView,
        para: &mut Estimator,
    ) -> Result<(), Diagnostic> {
        // A bulk change of the placement: the wire density map follows it, so the timer is the
        // one a build at the new places gives ([`crate::para::density`]).
        self.density_made = false;
        self.remake_density(placement)?;
        let all: Vec<u32> =
            (0..u32::try_from(self.graph.nets.driver.len()).unwrap_or(NONE)).collect();
        self.mark_nets(
            &all,
            BTreeSet::new(),
            &BTreeSet::new(),
            Some((placement, para)),
        )?;
        // Every net moves: the full update of the values is cheaper than a refresh.
        self.clock_dirty_to_stale();
        Ok(())
    }

    /// With a density term: the map of the placement `placement` takes the place of the map of
    /// the timer, so the wire models built from here on, by this timer and by every build again
    /// of it, read the new one; the estimator drops its entries when the map is another.
    ///
    /// # Errors
    /// As [`crate::prop::wire::density_map`].
    fn remake_density(&mut self, placement: &dyn PlacementView) -> Result<(), Diagnostic> {
        if self.density_made {
            // Made from these places already, by an earlier step of the same sync.
            return Ok(());
        }
        let Some(ctx) = &self.wire_ctx else {
            return Ok(());
        };
        let Some(term) = &ctx.density else {
            return Ok(());
        };
        let tile = crate::para::density_tile(&self.wire_knobs)?;
        let lut = Lut::load()?;
        let map = crate::prop::wire::density_map(
            &self.wire_in(ctx, lut, Placed::of(placement)).spec_in(),
            tile,
            ctx.dbu_per_um,
        )?;
        let slope = term.slope;
        if let Some(ctx) = self.wire_ctx.as_mut() {
            ctx.density = Some(crate::para::DensityTerm { slope, map });
        }
        self.density_made = true;
        Ok(())
    }

    /// Whether a sync that asks for `asked` nets again is a bulk change for the wire density
    /// map: the timer has a density term and the nets are at least half of its nets. The sync
    /// then makes a new map and asks for every net, which is at most twice the work it had; a
    /// smaller edit keeps the map ([`crate::para::density`]). O(1).
    fn bulk_for_density(&self, asked: usize) -> bool {
        self.wire_ctx.as_ref().is_some_and(|c| c.density.is_some())
            && 2 * asked >= self.graph.nets.driver.len()
    }

    /// What the syncs and incremental updates did so far.
    #[must_use]
    pub fn incr_stats(&self) -> IncrStats {
        self.stats
    }

    /// Marks vertex `v` for the forward propagation of the scenario in place.
    pub(crate) fn mark_fwd(&mut self, v: u32) {
        self.mark_fwd_at(self.cur, v);
    }

    /// Marks vertex `v` for the forward propagation of scenario `s`.
    pub(crate) fn mark_fwd_at(&mut self, s: usize, v: u32) {
        if let Some(&l) = self.graph.vlevel.get(v as usize)
            && l != NONE
        {
            self.sv[s].pending.fwd.insert((l, v));
            self.sv[s].pending.arr_only.remove(&v);
        }
    }

    /// Marks vertex `v` of the scenario in place because an arrival at its fan-in changed and
    /// nothing else: a vertex not yet marked joins `Pending::arr_only`, a vertex already marked
    /// keeps the kind of its mark.
    fn mark_fwd_arrival(&mut self, v: u32) {
        let s = self.cur;
        if let Some(&l) = self.graph.vlevel.get(v as usize)
            && l != NONE
            && self.sv[s].pending.fwd.insert((l, v))
        {
            self.sv[s].pending.arr_only.insert(v);
        }
    }

    /// Marks vertex `v` for the backward propagation of the scenario in place.
    pub(crate) fn mark_bwd(&mut self, v: u32) {
        self.mark_bwd_at(self.cur, v);
    }

    /// Marks vertex `v` for the backward propagation of scenario `s`.
    pub(crate) fn mark_bwd_at(&mut self, s: usize, v: u32) {
        if let Some(&l) = self.graph.vlevel.get(v as usize)
            && l != NONE
        {
            self.sv[s].pending.bwd.insert((l, v));
        }
    }

    /// The error of the last sync, when it failed: the state is then not of any epoch.
    pub(crate) fn usable(&self) -> Result<(), Diagnostic> {
        let r = self.failed.clone().map_or(Ok(()), Err);
        // The sync settles the clock times of every scenario that is not stale
        // (`Timer::settle_clock_times`): no reader sees them out of date.
        debug_assert!(
            r.is_err()
                || self.sv.iter().all(|st| {
                    st.stale || st.clock_times == crate::timer::ClockTimesState::Current
                }),
            "clock times out of date in a scenario whose values are not stale"
        );
        r
    }

    /// Brings the arrivals and slews up to the level of `v`.
    pub(crate) fn forward_to(&mut self, v: VertexId) -> Result<(), Diagnostic> {
        self.usable()?;
        if self.sv[self.cur].stale {
            return self.update_values(&Job::new(None));
        }
        if !self.graph.is_live(v.0) {
            return Ok(());
        }
        // The borrow of a latch reads arrivals at any level and sets outputs at level 0, and
        // the tag IDs after a topology edit are known only at the end.
        if (self.sv[self.cur].pending.latches && !self.latches.is_empty())
            || self.sv[self.cur].pending.tag_check
        {
            return self.forward_all(&Job::new(None));
        }
        let end = self.graph.vlevel[v.0 as usize] + 1;
        self.forward_until(end, &Job::new(None))
    }

    /// Brings the required times down to the level of `v`, and everything they read.
    pub(crate) fn backward_to(&mut self, v: VertexId) -> Result<(), Diagnostic> {
        self.usable()?;
        let job = Job::new(None);
        if self.sv[self.cur].stale {
            return self.update_values(&job);
        }
        self.forward_all(&job)?;
        self.refresh_endpoints(&job)?;
        if !self.graph.is_live(v.0) {
            return Ok(());
        }
        let level = self.graph.vlevel[v.0 as usize];
        self.backward_down_to(level, &job)
    }

    /// Computes the whole forward frontier and, after a change, the time borrowing of latches.
    /// After a topology edit the tag IDs are then checked: when they are not in the order a
    /// full update gives them, a full update of the values runs.
    fn forward_all(&mut self, job: &Job) -> Result<(), Diagnostic> {
        if self.sv[self.cur].pending.latches && !self.latches.is_empty() {
            match self.settle_fast(job)? {
                latch_fast::Fast::Kept => self.stats.latch_fast += 1,
                latch_fast::Fast::Ran => {}
                latch_fast::Fast::Fallback => {
                    self.stats.latch_fallback += 1;
                    self.settle_latches(job)?;
                }
            }
        } else {
            self.sv[self.cur].pending.latches = false;
            self.forward_until(u32::MAX, job)?;
        }
        if self.sv[self.cur].pending.tag_check && !self.sv[self.cur].stale {
            // A walk over the tags (`TagLevels`), not over their slots.
            job.charge(self.sv[self.cur].tags.len() as u64)?;
            if !self.tags_in_order() {
                self.stats.tag_changes += 1;
                self.run_cause = Some(FullCause::TagOrder);
                return self.update_values(job);
            }
            self.sv[self.cur].pending.tag_check = false;
        }
        Ok(())
    }

    /// Whether the tag IDs and the exception state IDs are those a full update gives: a full
    /// update numbers the tags of all clocks first, then at each level the tags new in it,
    /// sorted (`TagTable::intern_level`), and the exception states new in a level before them,
    /// sorted by their entries (`prop::exc::intern_states`). So past the clock tags, the IDs
    /// must follow `(first level, tag)` with every tag held by some vertex, and the state IDs
    /// `(first level, entries)`.
    pub(crate) fn tags_in_order(&self) -> bool {
        // The counts must be those of the slots, or the check is wrong in silence: a test
        // reads them against a scan every time.
        #[cfg(test)]
        assert!(
            self.tag_counts_match_scan(),
            "the counts of the tag levels differ from a scan"
        );
        let nt = self.sv[self.cur].tags.len();
        let first: Vec<u32> = self.sv[self.cur].tag_levels.firsts(nt);
        let clock_tags = 2 * self.res.clocks.len();
        let mut prev: Option<(u32, crate::prop::tags::Tag)> = None;
        for (id, &fl) in first.iter().enumerate().skip(clock_tags) {
            let Some(tag) = self.sv[self.cur]
                .tags
                .get(TagId(u32::try_from(id).unwrap_or(NONE)))
            else {
                return false;
            };
            if fl == NONE || prev.is_some_and(|p| p >= (fl, tag)) {
                return false;
            }
            prev = Some((fl, tag));
        }
        let states = self.sv[self.cur].tags.states();
        let mut sfirst = vec![NONE; states.len()];
        for (id, &fl) in first.iter().enumerate() {
            if let Some(tag) = self.sv[self.cur]
                .tags
                .get(TagId(u32::try_from(id).unwrap_or(NONE)))
                && let Some(x) = sfirst.get_mut(tag.exc.0 as usize)
            {
                *x = (*x).min(fl);
            }
        }
        let mut sprev: Option<(u32, &[crate::cons::paths::Entry])> = None;
        for (s, &fl) in sfirst.iter().enumerate().skip(1) {
            let Some(e) = states.get(crate::prop::tags::ExcState(
                u32::try_from(s).unwrap_or(NONE),
            )) else {
                return false;
            };
            if fl == NONE || sprev.is_some_and(|p| p >= (fl, e)) {
                return false;
            }
            sprev = Some((fl, e));
        }
        true
    }

    /// The lowest level of each tag found by a walk over every tag slot: what `TagLevels`
    /// must give.
    #[cfg(test)]
    pub(crate) fn first_levels_scan(&self) -> Vec<u32> {
        let mut first = vec![NONE; self.sv[self.cur].tags.len()];
        for v in 0..self.graph.vertices() {
            let l = self.graph.vlevel[v];
            if l == NONE {
                continue;
            }
            for s in self.sv[self.cur].vals.slots(v) {
                let id = self.sv[self.cur].vals.tag_slots[s].0 as usize;
                if id < first.len() {
                    first[id] = first[id].min(l);
                }
            }
        }
        first
    }

    /// Whether the counts of `TagLevels` equal a fresh count from the slots.
    #[cfg(test)]
    pub(crate) fn tag_counts_match_scan(&self) -> bool {
        self.sv[self.cur]
            .tag_levels
            .firsts(self.sv[self.cur].tags.len())
            == self.first_levels_scan()
            && self.sv[self.cur].tag_levels
                == tag_levels::TagLevels::from_slots(
                    &self.graph,
                    &self.sv[self.cur].vals,
                    self.sv[self.cur].tags.len(),
                )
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
            &self.check_env_of(&self.sv[self.cur].tags, &self.sv[self.cur].vals),
            &self.latches,
            &self.endpoints,
        );
        let first = start.clone();
        self.reseed(start);
        self.sv[self.cur].unsettled.clear();
        self.sv[self.cur].clipped.clear();
        self.sv[self.cur].latch_trace = None;
        let mut last = vec![0_u32; self.latches.len()];
        let mut untimed = Vec::new();
        let mut round = 0;
        loop {
            round += 1;
            self.forward_until(u32::MAX, job)?;
            if self.full_runs != fulls {
                // The tags changed and a full update ran the iteration itself.
                return Ok(());
            }
            match self.latch_step(&self.sv[self.cur].tags, &self.sv[self.cur].vals, round) {
                Step::Settled => break,
                Step::Round(next, clipped) => {
                    let moved = changed(&self.sv[self.cur].seeds, &next);
                    self.note_moves(&mut last, &moved, round);
                    self.reseed(next);
                    self.clip_more(&clipped);
                }
                Step::Stop(unsettled) => {
                    untimed = behind(&self.graph, &self.latches, &unsettled, &self.ep_of);
                    self.sv[self.cur].unsettled = unsettled;
                    break;
                }
            }
        }
        // The endpoints that become or stop being not timed get their check again.
        let flipped: Vec<u32> = {
            let (a, b): (BTreeSet<u32>, BTreeSet<u32>) = (
                self.sv[self.cur].untimed.iter().copied().collect(),
                untimed.iter().copied().collect(),
            );
            a.symmetric_difference(&b).copied().collect()
        };
        self.sv[self.cur].pending.ends.extend(flipped);
        let st = &mut self.sv[self.cur];
        st.latch_trace = (st.unsettled.is_empty() && st.clipped.is_empty())
            .then_some(latch_fast::LatchTrace { init: first, last });
        st.untimed = untimed;
        st.latch_rounds = round;
        st.notes_stale = true;
        st.pending.latches = false;
        st.latch_start.clear();
        st.latch_seen.clear();
        Ok(())
    }

    /// Takes the borrows `next` and marks the outputs of the latches whose borrow changed.
    fn reseed(&mut self, next: Seeds) {
        let moved = changed(&self.sv[self.cur].seeds, &next);
        for i in 0..self.latches.len() {
            let d = self.latches[i].d.0;
            if moved.binary_search(&d).is_ok() {
                let old = self.sv[self.cur].seeds.get(&d).cloned();
                self.mark_latch_outs(i, old.as_ref(), next.get(&d));
            }
        }
        self.sv[self.cur].seeds = next;
    }

    /// Marks the outputs of latch `i`, whose borrow moves from `old` to `new`, and with the
    /// waveform model the sinks of the outputs when the held slew of the data pin moved: they
    /// read it through the shape of the driver (`prop::fwd::InKind::Data`), so they are marked
    /// when that slew moved, not when the times alone did.
    pub(crate) fn mark_latch_outs(
        &mut self,
        i: usize,
        old: Option<&crate::checks::latch::Seed>,
        new: Option<&crate::checks::latch::Seed>,
    ) {
        let slew_bits =
            |s: Option<&crate::checks::latch::Seed>| s.map(|s| s.slew.map(|r| r.map(f64::to_bits)));
        let outs: Vec<u32> = self.latches[i].outs.iter().map(|q| q.0).collect();
        self.sv[self.cur]
            .latch_moved
            .get_mut()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .extend(outs.iter().copied());
        let mut sinks = Vec::new();
        if self.wave && slew_bits(old) != slew_bits(new) {
            for &q in &outs {
                sinks.extend(self.graph.net_sinks_of(q as usize));
            }
        }
        for q in outs {
            self.mark_fwd(q);
        }
        for t in sinks {
            self.mark_fwd(t);
        }
    }

    /// Computes the forward frontier below level `end`, a level at a time.
    fn forward_until(&mut self, end: u32, job: &Job) -> Result<(), Diagnostic> {
        self.sv[self.cur].clock_unread = false;
        while let Some(&(level, _)) = self.sv[self.cur].pending.fwd.first() {
            if level >= end {
                break;
            }
            let verts: Vec<u32> = self.sv[self.cur]
                .pending
                .fwd
                .range((level, 0)..=(level, NONE))
                .map(|x| x.1)
                .collect();
            if self.forward_level(level, &verts, job)? {
                break;
            }
        }
        Ok(())
    }

    /// Computes the pending vertices of the stages between `starts` and `stops`: the vertices
    /// reached from a start through the fan-out, and `beyond` more hops of the fan-out past a
    /// stop (a stop is computed, and the fan-out is followed from it for `beyond` hops only), a
    /// level at a time in the order of the levels. A vertex of the stage that is not pending is
    /// not touched, and no pending vertex outside it is computed.
    fn forward_stage(
        &mut self,
        starts: &[VertexId],
        stops: &[VertexId],
        beyond: u32,
        job: &Job,
    ) -> Result<(), Diagnostic> {
        self.sv[self.cur].clock_unread = false;
        let stage = stage_set(&self.graph, starts, stops, beyond);
        loop {
            // The pending vertices of the stage at its lowest level.
            let mut next: Option<u32> = None;
            for &v in &stage {
                let level = self.graph.vlevel[v as usize];
                if self.sv[self.cur].pending.fwd.contains(&(level, v))
                    && next.is_none_or(|l| level < l)
                {
                    next = Some(level);
                }
            }
            let Some(level) = next else {
                return Ok(());
            };
            let verts: Vec<u32> = stage
                .iter()
                .copied()
                .filter(|&v| {
                    self.graph.vlevel[v as usize] == level
                        && self.sv[self.cur].pending.fwd.contains(&(level, v))
                })
                .collect();
            if self.forward_level(level, &verts, job)? {
                return Ok(());
            }
        }
    }

    /// Computes the vertices `verts` of `level`, taken out of the pending frontier, and places
    /// the results. `true` when the tags of a vertex changed and a full update of the values ran
    /// instead.
    fn forward_level(&mut self, level: u32, verts: &[u32], job: &Job) -> Result<bool, Diagnostic> {
        // Charge before taking the vertices, so a spent budget loses no work.
        job.charge(verts.len() as u64)?;
        let mut reuse = Vec::with_capacity(verts.len());
        for &v in verts {
            self.sv[self.cur].pending.fwd.remove(&(level, v));
            reuse.push(self.sv[self.cur].pending.arr_only.remove(&v));
        }
        // A vertex whose arrivals do not come from its fan-in alone computes in full, its counts
        // and fallbacks included.
        {
            let env = self.env();
            for (r, &v) in reuse.iter_mut().zip(verts) {
                *r = *r && reusable(&env, v as usize);
            }
        }
        self.stats.forward += verts.len() as u64;
        let mut outs = {
            let env = self.env();
            eval_reusing(
                &env,
                &self.sv[self.cur].vals,
                &self.sv[self.cur].tags,
                verts,
                &reuse,
                &self.sv[self.cur].arc_delay,
                self.grain,
            )
        };
        // The counts and fallbacks of the delays a reusing vertex did not compute are those it
        // has (its delays are the stored ones).
        for ((&v, o), &r) in verts.iter().zip(&mut outs).zip(&reuse) {
            if r {
                let vi = v as usize;
                let st = &self.sv[self.cur];
                o.dropped_input = st.v_dropped[vi];
                o.fallbacks = st.v_fallbacks.get(&v).cloned().unwrap_or_default();
            }
        }
        self.stats.arrival_only += reuse.iter().filter(|r| **r).count() as u64;
        // The slots of a vertex stay where they are only when its tags do; a vertex with no
        // slots gets its run in the append area.
        let mut rows = Vec::with_capacity(outs.len());
        for (&v, o) in verts.iter().zip(&outs) {
            let slots = self.slots(VertexId(v));
            match id_row(&self.sv[self.cur].tags, o) {
                Some(row)
                    if (slots.is_empty() && !row.is_empty())
                        || (row.len() == slots.len()
                            && row
                                .iter()
                                .zip(slots)
                                .all(|(r, s)| r.0 == self.sv[self.cur].vals.tag_slots[s])) =>
                {
                    rows.push(row);
                }
                _ => {
                    self.stats.tag_changes += 1;
                    self.run_cause = Some(FullCause::TagSlot);
                    self.update_values(job)?;
                    return Ok(true);
                }
            }
        }
        for ((&v, o), row) in verts.iter().zip(outs).zip(rows) {
            self.note_latch_seen(v);
            self.place_forward(v, o, &row);
        }
        Ok(false)
    }

    /// Notes the data pin `v` of a latch as computed since the last settle (`incr::latch_fast`).
    fn note_latch_seen(&mut self, v: u32) {
        if let Some(&e) = self.ep_of.get(v as usize)
            && e != NONE
            && self.endpoints[e as usize].kind == crate::checks::EndKind::LatchD
        {
            self.sv[self.cur].latch_seen.insert(v);
        }
    }

    /// Writes the result of vertex `v` and marks what it changed.
    fn place_forward(&mut self, v: u32, o: VOut, row: &[(TagId, Arr)]) {
        let vi = v as usize;
        let mut changed = false;
        let mut slew_changed = false;
        if self.sv[self.cur].vals.slots(vi).is_empty() && !row.is_empty() {
            self.append_slots(v, row);
            changed = true;
        }
        let lo = self.sv[self.cur].vals.tag_lo[vi] as usize;
        for (k, (_, arr)) in row.iter().enumerate() {
            for el in El::ALL {
                for rf in Rf::ALL {
                    let ix = Values::time_ix(lo + k, el, rf);
                    let x = arr[el.idx()][rf.idx()];
                    if self.sv[self.cur].vals.arrival[ix].to_bits() != x.to_bits() {
                        self.sv[self.cur].vals.arrival[ix] = x;
                        changed = true;
                    }
                }
            }
        }
        for el in El::ALL {
            for rf in Rf::ALL {
                let ix = Values::slew_ix(vi, el, rf);
                let x = o.slew[el.idx()][rf.idx()];
                if self.sv[self.cur].vals.slew[ix].to_bits() != x.to_bits() {
                    self.sv[self.cur].vals.slew[ix] = x;
                    changed = true;
                    slew_changed = true;
                }
            }
        }
        for &(a, d) in &o.arcs {
            let ai = a as usize;
            if self.sv[self.cur]
                .arc_delay
                .get(ai)
                .map(|x| x.map(|y| y.map(f64::to_bits)))
                != d.map(|x| x.map(|y| y.map(f64::to_bits)))
            {
                self.sv[self.cur].arc_delay.set(ai, d);
                // The required times of the start of the arc read its delay.
                if carries_required(&self.graph, ai) {
                    self.mark_bwd(self.graph.arcs.from[ai]);
                }
            }
        }
        self.sv[self.cur].v_dropped[vi] = o.dropped_input;
        if o.fallbacks.is_empty() {
            self.sv[self.cur].v_fallbacks.remove(&v);
        } else {
            self.sv[self.cur].v_fallbacks.insert(v, o.fallbacks);
        }
        if !changed {
            self.stats.stopped += 1;
            return;
        }
        let targets: Vec<u32> = self
            .graph
            .fanout
            .row(vi)
            .iter()
            .map(|a| a.0 as usize)
            .filter(|&ai| {
                !self.graph.arcs.disabled[ai]
                    && !matches!(self.graph.arcs.kind[ai], ArcKind::Check(_))
            })
            .map(|ai| self.graph.arcs.to[ai])
            .collect();
        // The delays of the arcs out of `v` read its slew, never its arrivals. With the waveform
        // model the sinks of the net behind a cell arc read the slew at its input as well, except
        // behind a cut arc, whose input is not the stored slew (`prop::fwd::InKind`).
        let behind: Vec<u32> = if slew_changed && self.wave {
            self.graph
                .fanout
                .row(vi)
                .iter()
                .map(|a| a.0 as usize)
                .filter(|&ai| {
                    !self.graph.arcs.disabled[ai]
                        && !self.graph.arcs.cut[ai]
                        && matches!(self.graph.arcs.kind[ai], ArcKind::Cell(_))
                })
                .flat_map(|ai| self.graph.net_sinks_of(self.graph.arcs.to[ai] as usize))
                .collect()
        } else {
            Vec::new()
        };
        for t in targets {
            if slew_changed {
                self.mark_fwd(t);
            } else {
                self.mark_fwd_arrival(t);
            }
        }
        for t in behind {
            self.mark_fwd(t);
        }
        if self.ep_of[vi] != NONE {
            self.sv[self.cur].pending.ends.insert(self.ep_of[vi]);
            self.mark_end(self.ep_of[vi]);
        }
    }

    /// Gives vertex `v`, which has no tag slots, a run of slots in the append area for the
    /// tags of `row`, with no values yet. Its required times and those of the starts of its
    /// fan-in read the new slots, so they are marked; so is its check.
    fn append_slots(&mut self, v: u32, row: &[(TagId, Arr)]) {
        let vi = v as usize;
        let lo = self.sv[self.cur].vals.tag_slots.len();
        let level = self.graph.vlevel[vi];
        for &(id, _) in row {
            self.sv[self.cur].vals.tag_slots.push(id);
            self.sv[self.cur].tag_levels.add(id.0 as usize, level);
        }
        let n = self.sv[self.cur].vals.tag_slots.len();
        self.sv[self.cur].vals.arrival.resize(n * 4, f64::NAN);
        self.sv[self.cur].vals.required.resize(n * 4, f64::NAN);
        self.sv[self.cur].vals.tag_lo[vi] = u32::try_from(lo).unwrap_or(NONE);
        self.sv[self.cur].vals.tag_hi[vi] = u32::try_from(n).unwrap_or(NONE);
        self.stats.appended += 1;
        self.sv[self.cur].pending.tag_check = true;
        self.mark_bwd(v);
        let starts: Vec<u32> = self
            .graph
            .fanin
            .row(vi)
            .iter()
            .map(|a| a.0 as usize)
            .filter(|&ai| carries_required(&self.graph, ai))
            .map(|ai| self.graph.arcs.from[ai])
            .collect();
        for u in starts {
            self.mark_bwd(u);
        }
    }

    /// Computes the checks of the marked endpoints again; a changed one marks its vertex for
    /// the backward propagation.
    fn refresh_endpoints(&mut self, job: &Job) -> Result<(), Diagnostic> {
        if self.sv[self.cur].pending.ends.is_empty() {
            return Ok(());
        }
        job.charge(self.sv[self.cur].pending.ends.len() as u64)?;
        let ends: Vec<u32> = std::mem::take(&mut self.sv[self.cur].pending.ends)
            .into_iter()
            .collect();
        self.stats.endpoints += ends.len() as u64;
        let rows: Vec<Vec<(usize, Arr)>> = {
            let ce = CheckEnv {
                graph: &self.graph,
                lib: &self.sv[self.cur].lib,
                calc: calc(self.mode) as &dyn DelayCalc,
                res: &self.res,
                clk: &self.clk,
                ct: &self.sv[self.cur].ct,
                rel: &self.rel,
                tags: &self.sv[self.cur].tags,
                vals: &self.sv[self.cur].vals,
                out_delays: &self.out_delays,
                hold_off: self.buffered.is_some(),
                boundary: &self.bseeds,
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
            if self.sv[self.cur].untimed.binary_search(&e).is_ok() {
                row.clear();
            }
            if !same_rows(&self.sv[self.cur].init[ei], &row) {
                self.sv[self.cur].init[ei] = row;
                self.mark_bwd(self.endpoints[ei].vertex.0);
            }
        }
        Ok(())
    }

    /// Computes the backward frontier from the highest level down to level `lo`.
    fn backward_down_to(&mut self, lo: u32, job: &Job) -> Result<(), Diagnostic> {
        while let Some(&(level, _)) = self.sv[self.cur].pending.bwd.last() {
            if level < lo {
                break;
            }
            let verts: Vec<u32> = self.sv[self.cur]
                .pending
                .bwd
                .range((level, 0)..=(level, NONE))
                .map(|x| x.1)
                .collect();
            job.charge(verts.len() as u64)?;
            for &v in &verts {
                self.sv[self.cur].pending.bwd.remove(&(level, v));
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
                let lo_slot = self.sv[self.cur].vals.tag_lo[vi] as usize;
                let mut changed = false;
                for (k, cell) in cells.iter().enumerate() {
                    let at = (lo_slot + k) * 4;
                    let old: [f64; 4] = [
                        self.sv[self.cur].vals.required[at],
                        self.sv[self.cur].vals.required[at + 1],
                        self.sv[self.cur].vals.required[at + 2],
                        self.sv[self.cur].vals.required[at + 3],
                    ];
                    if bits(&old) != bits(cell) {
                        self.sv[self.cur].vals.required[at..at + 4].copy_from_slice(cell);
                        changed = true;
                    }
                }
                if !changed {
                    self.stats.stopped += 1;
                    continue;
                }
                // The slack of an endpoint reads its required times as well as its arrivals.
                if self.ep_of[vi] != NONE {
                    self.mark_end(self.ep_of[vi]);
                }
                let starts: Vec<u32> = self
                    .graph
                    .fanin
                    .row(vi)
                    .iter()
                    .map(|a| a.0 as usize)
                    .filter(|&ai| carries_required(&self.graph, ai))
                    .map(|ai| self.graph.arcs.from[ai])
                    .collect();
                for u in starts {
                    self.mark_bwd(u);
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
            e => self.sv[self.cur].init.get(e as usize).map(Vec::as_slice),
        };
        self.required_from(u, init)
    }

    /// [`Timer::vertex_required`] with the check rows `init` of the vertex given.
    pub(crate) fn required_from(&self, u: usize, init: Option<&[(usize, Arr)]>) -> Vec<[f64; 4]> {
        let vals = &self.sv[self.cur].vals;
        vals.slots(u)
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
                        tags: &self.sv[self.cur].tags,
                    },
                    crate::prop::bwd::SlotIndex::of(vals),
                    &self.sv[self.cur].arc_delay,
                    u,
                    vals.tag_slots[slot],
                    |i| vals.required[i],
                    &mut cell,
                );
                cell
            })
            .collect()
    }

    /// Builds the timer again from `snap` with its configuration, at the positions of
    /// `placement` and with the models of `para`, keeping its statistics.
    fn rebuild(
        &mut self,
        why: Rebuild,
        snap: &Snapshot,
        placement: &dyn PlacementView,
        para: &mut Estimator,
        job: &Job,
    ) -> Result<(), Diagnostic> {
        let _phase = job.live().phase("rebuild");
        if self.seeding.is_some() {
            note_seeded_build();
        }
        // A build again builds every net, so it makes the map of its placement, whatever the
        // cause; only the fresh build of a check takes the map of the timer.
        let _ = why;
        let t = self.fresh(snap, placement, para, job, false)?;
        let mut stats = self.stats;
        // No read since the last rebuild: its full run is paid for nothing. The cause is one
        // value for all scenarios: a rebuild makes every scenario stale at once and only a
        // read of one clears it, so the rebuild counts when every scenario is still stale.
        if self.stale_cause.is_rebuild() && self.sv.iter().all(|st| st.stale) {
            stats.rebuilds_before_read += 1;
        }
        // The resolution of a fresh build has nothing a check could compare with.
        let checked = (
            stats.resolution_kept + stats.resolution_patched,
            stats.resolution_patched,
        );
        // The same for the clock refreshes: a fresh build has none.
        let clock_checked = stats.clock_refreshes;
        *self = t;
        self.stats = stats;
        (self.kept_checked, self.patch_checked) = checked;
        self.clock_checked = clock_checked;
        self.stats.rebuilds += 1;
        self.stale_cause = FullCause::after(why);
        Ok(())
    }

    /// A timer built from `snap` with the configuration of this one, at the positions of
    /// `placement` and with the models of `para`. With `keep_map` it takes the wire density map
    /// of this timer, else it makes one from `placement`.
    ///
    /// # Errors
    /// The errors of [`Timer::new`].
    pub(crate) fn fresh(
        &self,
        snap: &Snapshot,
        placement: &dyn PlacementView,
        para: &mut Estimator,
        job: &Job,
        keep_map: bool,
    ) -> Result<Timer, Diagnostic> {
        let src = NetlistSource::new_checked(snap, Some(job), self.cut_blocks)?;
        let libs = snap.design.libs.clone().ok_or_else(|| {
            Diagnostic::new(crate::codes::NO_LIBRARY, "the design has no library set")
        })?;
        let (views, cons) = crate::scenario::Views::of_design(&snap.design)?;
        let mut cfg = self.config();
        if !keep_map {
            cfg.density = None;
        }
        let (t, _) = Timer::build(
            Box::new(src.in_mode(&views.scenarios[0].mode)),
            Wires {
                placement,
                para,
                design: Some(&snap.design),
            },
            &libs,
            &cons,
            &views,
            &cfg,
            job,
        )?;
        Ok(t)
    }

    /// The vertices of the pins of instance `inst` in `snap`.
    /// An instance whose row an undo took away has none.
    fn inst_vertices(&self, snap: &Snapshot, inst: craft_core::id::InstId) -> Vec<u32> {
        if inst.raw() >= snap.design.insts.len() {
            return Vec::new();
        }
        snap.design
            .pins_of(inst)
            .into_iter()
            .filter_map(|p| self.graph.vertex(SrcPin(p.raw())))
            .collect()
    }

    /// The reason to build again for an edit of a graph that split pins of pads, or `None` when
    /// the patch keeps it. A move is patched: it marks the vertices and the nets that the split
    /// added for the pins and the nets it marks. A topology edit is patched as well (it builds
    /// again when it touches a net that has a bidirectional pin, see `apply_topology`), and a
    /// change of the cell of a pad builds again: its arcs into the driver side change with it.
    fn pad_edit(&self, snap: &Snapshot, local: &Local) -> Option<Rebuild> {
        // A pad whose cell changes: its arcs into the driver side change with it.
        let pad_pin = |v: u32| {
            self.graph
                .shadows_of(self.graph.vertex_src[v as usize])
                .next()
                .is_some()
        };
        local
            .resized
            .iter()
            .any(|&(i, ..)| self.inst_vertices(snap, i).into_iter().any(pad_pin))
            .then_some(Rebuild::Topology(TopoSite::PadResize))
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

    /// Applies the changes of a local update and marks the frontier. A topology edit is
    /// patched into the graph first (`edit`); `Some` is the reason to build again when the
    /// patch cannot keep the timer.
    fn apply(
        &mut self,
        snap: &Snapshot,
        local: &Local,
        placement: &dyn PlacementView,
        para: &mut Estimator,
        job: &Job,
    ) -> Result<Option<Rebuild>, Diagnostic> {
        let mut verts: BTreeSet<u32> = BTreeSet::new();
        let mut nets: BTreeSet<u32> = BTreeSet::new();
        // A cell a corner of a scenario lacks cannot be timed there: the rebuild gives the
        // build's error (`TIM0801`) and no scenario is timed with the tables of another corner.
        if self.uses_missing_cell(snap, local) {
            return Ok(Some(Rebuild::Library));
        }
        if !self.graph.shadows.is_empty()
            && let Some(why) = self.pad_edit(snap, local)
        {
            return Ok(Some(why));
        }
        if let Some(topo) = &local.topo {
            match self.apply_topology(snap, topo, local.floorplan, job)? {
                edit::Patched::Rebuild(why) => return Ok(Some(why)),
                edit::Patched::Done { verts: v, nets: n } => {
                    verts.extend(v);
                    nets.extend(n);
                }
            }
        } else {
            self.src
                .as_netlist_mut()
                .ok_or_else(|| {
                    invariant("a local update of a timer whose source is not a netlist")
                })?
                .refresh(snap, local.floorplan);
        }
        let nl = self
            .src
            .as_netlist()
            .ok_or_else(|| invariant("a local update of a timer whose source is not a netlist"))?;
        nets.extend(local.nets.iter().filter_map(|&n| nl.flat_net_of(n)));
        let mut ends: BTreeSet<u32> = BTreeSet::new();
        for &(inst, old, new) in &local.resized {
            let (o, n) = (
                self.sv[self.cur].lib.cells[old.raw() as usize].arcs.start,
                self.sv[self.cur].lib.cells[new.raw() as usize].arcs.start,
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
        if local.all_placement || self.bulk_for_density(nets.len()) {
            // A bulk change (of the placement as a whole, or a commit that asks for at least half
            // of the nets again, as a placement command writes it cell by cell): a new map,
            // before any net is built again, and every net reads it.
            self.remake_density(placement)?;
            nets.extend(0..u32::try_from(self.graph.nets.driver.len()).unwrap_or(NONE));
        }
        // The nets that a split added for a net the edit marks: their driver and sinks are the
        // split pins, which are marked with them.
        if !self.graph.shadows.is_empty() {
            let more: Vec<u32> = nets
                .iter()
                .flat_map(|&n| self.graph.split_nets_of(n))
                .collect();
            nets.extend(more);
        }
        #[cfg(test)]
        if let Some(k) = SKIP_DIRTY_NET.with(std::cell::Cell::get)
            && let Some(&n) = nets.iter().nth(k)
        {
            nets.remove(&n);
        }
        job.charge((verts.len() + nets.len()) as u64)?;
        let list: Vec<u32> = nets.into_iter().collect();
        self.mark_nets(&list, verts, &ends, Some((placement, para)))?;
        // A topology edit past the bound of the overflow: renumber in place, the frontier
        // with it (deferred until `end_partial` while in partial mode).
        if !self.partial && local.topo.is_some() && self.overflow_passed() {
            self.renumber_in_place(job)?;
        }
        Ok(None)
    }

    /// Whether the edit gives an instance a cell that the corner of a scenario lacks: a resize
    /// to such a cell or an added instance of one. Work in the size of the edit.
    fn uses_missing_cell(&self, snap: &Snapshot, local: &Local) -> bool {
        use craft_db::MasterRef;
        let corners: Vec<&craft_db::Corner> = self
            .scenarios
            .iter()
            .filter_map(|s| snap.design.corners.iter().find(|c| c.name == s.corner))
            .collect();
        let lacks = |c: craft_core::id::LibCellId| {
            corners
                .iter()
                .any(|k| k.map.get(c.raw() as usize).is_none_or(Option::is_none))
        };
        local.resized.iter().any(|&(_, _, new)| lacks(new))
            || local.topo.as_ref().is_some_and(|t| {
                t.added.iter().any(|&i| {
                    matches!(*snap.design.insts.master.get(i.raw()),
                        MasterRef::LibCell(c) if lacks(c))
                })
            })
    }

    /// Computes the loads of `nets` (ascending) again, and their wire models from `wires` (the
    /// positions and the estimator) when given, and marks their pins, with `verts` and `ends`,
    /// as the frontier.
    fn mark_nets(
        &mut self,
        list: &[u32],
        mut verts: BTreeSet<u32>,
        ends: &BTreeSet<u32>,
        wires: Option<(&dyn PlacementView, &mut Estimator)>,
    ) -> Result<(), Diagnostic> {
        for &n in list {
            // The load of a net is of the library of the corner: in every scenario.
            for st in &mut self.sv {
                st.loads[n as usize] =
                    net_load(&self.graph, &st.lib, &self.res, &self.info, n as usize);
            }
            let driver = self.graph.nets.driver[n as usize];
            // A net of the ideal clock network has no wire model, and its pins have the ideal
            // clock arrival whatever the net: nothing on it changes. A net that the clock
            // pre-pass reads (of a propagated clock, or on the way of an ideal one to a pin where
            // it starts as data) changes the clock times behind it: they are out of date, and
            // the sync refreshes them once its edits are in (`Timer::settle_clock_times`): the
            // pre-pass runs again, and the readers of the entries that changed are marked.
            if driver != NONE && self.clk.is_timed(VertexId(driver)) && !fault!(ClockNetUnmarked) {
                // Counted once for the sync, and only when a scenario has values to keep.
                if !self.clock_dirty && self.sv.iter().any(|st| !st.stale) {
                    self.stats.clock_updates += 1;
                }
                self.clock_dirty = true;
                // A conservative refresh of the notes, not a rule with a hook: the pins of a
                // member net are not marked (`continue` below), and no test shows a note that
                // changes through this flag alone.
                for st in &mut self.sv {
                    st.clock_times = crate::timer::ClockTimesState::OutOfDate;
                    if !st.stale {
                        st.notes_stale = true;
                    }
                }
            }
            if driver != NONE && self.clk.is_member(VertexId(driver)) {
                continue;
            }
            if driver != NONE {
                verts.insert(driver);
            }
            verts.extend(self.graph.nets.sinks.row(n as usize).iter().copied());
        }
        if let Some((placement, para)) = wires {
            self.rebuild_wire(list, placement, para)?;
        } else if self.wire_ctx.is_none() {
            self.rebuild_rows_without_wire(list, true, true)?;
        }
        if !verts.is_empty() || !ends.is_empty() {
            for s in 0..self.sv.len() {
                if self.sv[s].stale {
                    continue;
                }
                for &v in &verts {
                    self.mark_fwd_at(s, v);
                }
                let st = &mut self.sv[s];
                st.pending.ends.extend(ends.iter().copied());
                st.notes_stale = true;
                st.pending.latches = true;
                if !self.latches.is_empty() {
                    // The edit's start set, kept until a settle ends (`incr::latch_fast`).
                    st.latch_start.extend(verts.iter().copied());
                    st.latch_start
                        .extend(ends.iter().map(|&e| self.endpoints[e as usize].vertex.0));
                }
            }
        }
        Ok(())
    }

    /// Asks `para` for the wire models of `list` (ascending) at the positions of `placement`,
    /// with `timing.wire = steiner`; every other net keeps its model.
    ///
    /// # Errors
    /// `TIM0401` for a net with a pin without a location.
    pub(crate) fn rebuild_wire(
        &mut self,
        list: &[u32],
        placement: &dyn PlacementView,
        para: &mut Estimator,
    ) -> Result<(), Diagnostic> {
        let Some(ctx) = self.wire_ctx.clone() else {
            // `timing.wire = none`: the stored networks are the only models.
            if self.wire.is_some() {
                let (built, unusable) = self.stored_wire(placement, list);
                if let Some(model) = self.wire.as_mut() {
                    model.set(list, built);
                    model.add_unusable(&unusable);
                }
            }
            return self.rebuild_rows_without_wire(list, true, true);
        };
        let lut = Lut::load()?;
        let (built, pieces) = request(
            &self.wire_in(&ctx, lut, Placed::of(placement)),
            para,
            list,
            &self.bufnets,
        )?;
        if let Some(model) = self.wire.as_mut() {
            model.set(list, built);
        }
        if self.buffered.is_some() {
            self.put_rows(list, &pieces, true);
        }
        Ok(())
    }

    /// Puts the rows of `list` in the table: every net in one parallel pass, as a build does
    /// (the path of a bulk placement), else a patch whose work is the edit's.
    fn put_rows(&mut self, list: &[u32], pieces: &[crate::para::BufPiece], may_compact: bool) {
        if may_compact && list.len() == self.graph.nets.driver.len() {
            self.bufnets.install(list.len(), pieces);
        } else {
            self.bufnets.patch(list, pieces, may_compact);
        }
    }

    /// With `timing.wire = none` and a buffered-net model: the rows of `list` (ascending), made
    /// again by the marks of `net_load`. `may_compact` as in `BufTable::patch`.
    ///
    /// # Errors
    /// As `prop::wire::rows_without_wire`.
    pub(crate) fn rebuild_rows_without_wire(
        &mut self,
        list: &[u32],
        may_compact: bool,
        stored: bool,
    ) -> Result<(), Diagnostic> {
        let (Some(b), Some(classes)) = (&self.buffered, &self.classes) else {
            return Ok(());
        };
        let pieces = crate::prop::wire::rows_without_wire(
            &crate::prop::wire::NoWireIn {
                graph: &self.graph,
                lib: &self.sv[self.cur].lib,
                clk: &self.clk,
                info: &self.info,
                res: &self.res,
                model: &*b.model,
                classes,
                stored: if stored { self.stored.as_deref() } else { None },
            },
            list,
        )?;
        self.put_rows(list, &pieces, may_compact);
        Ok(())
    }

    /// As [`Timer::rebuild_wire`], with the scratch models of `para` (its scratch masters
    /// apply, nothing of it changes): the cone of a move.
    ///
    /// # Errors
    /// `TIM0401` for a net with a pin without a location.
    pub(crate) fn scratch_wire(
        &mut self,
        list: &[u32],
        placement: &dyn PlacementView,
        para: &Estimator,
    ) -> Result<(), Diagnostic> {
        let Some(ctx) = self.wire_ctx.clone() else {
            // `timing.wire = none`: the edit drops the stored networks of these nets.
            if let Some(model) = self.wire.as_mut() {
                model.set(list, vec![None; list.len()]);
            }
            return self.rebuild_rows_without_wire(list, false, false);
        };
        let lut = Lut::load()?;
        let (built, pieces) = {
            let w = self.wire_in(&ctx, lut, para.placed(placement));
            let w = crate::prop::wire::WireIn { stored: None, ..w };
            crate::prop::wire::scratch(&w, para, list, &self.bufnets)?
        };
        if let Some(model) = self.wire.as_mut() {
            model.set(list, built);
        }
        if self.buffered.is_some() {
            self.bufnets.patch(list, &pieces, false);
        }
        Ok(())
    }

    /// Resolves the constraints again on the graph of this timer, as the build of a timer does
    /// (the library of scenario 0, the connectivity of the source, the case analysis, the
    /// resolution with its log of lookups, the trace of the clock network), charging `job`.
    ///
    /// The clock network of the trace is dropped: a caller compares the tables and the
    /// diagnostics, never the network (a resolution that gives the same tables traces the same
    /// network on the same graph).
    ///
    /// # Errors
    /// `TIM0108` without a library set; the error of reading the connectivity of the source or
    /// of the job (cancelled, over its budget). The outer `Ok` holds the constraints that do
    /// not resolve on this graph as [`Failed`].
    pub(crate) fn resolve_again(
        &self,
        snap: &Snapshot,
        job: &Job,
    ) -> Result<Result<Again, Failed>, Diagnostic> {
        use crate::timer::notes_of;
        let libs = snap.design.libs.clone().ok_or_else(|| {
            Diagnostic::new(crate::codes::NO_LIBRARY, "the design has no library set")
        })?;
        let kinds: Vec<crate::source::PinKind> = self.info.iter().map(|i| i.kind).collect();
        let lib = &self.sv[0].lib;
        let live = job.live();
        // The connectivity the queries with `-of_objects` and `-filter` read.
        let phase = live.phase("input");
        let topo = self.src.input(lib, job)?;
        let (_, cons) = crate::scenario::Views::of_design(&snap.design)?;
        drop(phase);
        let phase = live.phase("case");
        let (seeds, case) = match crate::cons::case_analysis(
            &cons,
            self.src.objects(),
            &self.graph,
            lib,
            Some(&libs),
            Some(&topo),
        ) {
            Ok(ok) => ok,
            Err(ds) => {
                return Ok(Err(Failed {
                    what: format!("the case analysis{}", first_message(&ds)),
                    case_notes: None,
                }));
            }
        };
        drop(phase);
        let case_notes = notes_of(&case);
        let mut case_pins: Vec<(VertexId, bool)> = seeds;
        case_pins.sort_unstable();
        let phase = live.phase("resolve");
        let (mut res, res_diags, qlog, specs) = match crate::cons::resolve_logged_in(
            &cons,
            self.src.objects(),
            &self.graph,
            lib,
            Some(&libs),
            crate::cons::ClockCx {
                names: self.src.names(),
                kinds: &kinds,
                topo: Some(&topo),
            },
            &live,
        ) {
            Ok(x) => x,
            Err(ds) => {
                return Ok(Err(Failed {
                    what: format!("the whole set{}", first_message(&ds)),
                    case_notes: Some(case_notes),
                }));
            }
        };
        drop(phase);
        let _phase = live.phase("trace");
        let (_, trace_diags) =
            crate::cons::clocks::trace(&self.graph, lib, &mut res, self.src.names(), &kinds);
        Ok(Ok(Again {
            case_pins,
            case_notes,
            res,
            res_diags,
            trace_diags,
            qlog,
            specs,
        }))
    }

    /// Resolves the constraints again on the graph of this timer and compares with what the
    /// edits kept: the tables, and the diagnostics (code and message, in order) of the walk of
    /// `set_case_analysis`, of the resolution and of the trace of the clock network.
    ///
    /// # Errors
    /// `TIM0609` naming the first table or the diagnostics that differ; `TIM0108` without a
    /// library set; the errors of [`Timer::resolve_again`].
    fn check_resolution(&self, snap: &Snapshot, job: &Job) -> Result<(), Diagnostic> {
        use crate::timer::notes_of;
        let differs = |what: &str| {
            Diagnostic::new(
                crate::codes::RESOLUTION_KEPT,
                format!("{what} of the resolved constraints differs from a global resolution"),
            )
        };
        let again = match self.resolve_again(snap, job)? {
            Ok(a) => a,
            Err(f) => {
                if f.case_notes.is_some_and(|n| n != self.case_notes) {
                    return Err(differs("the diagnostics of `set_case_analysis`"));
                }
                return Err(differs(&f.what));
            }
        };
        if again.case_notes != self.case_notes {
            return Err(differs("the diagnostics of `set_case_analysis`"));
        }
        if let Some(table) = again.res.first_difference(&self.res) {
            return Err(differs(&format!("the table `{table}`")));
        }
        // The log of the queries is a table of the resolution too: the flat nets the lookups
        // returned or the queries read, and the ports (numbered after the pin rows, which an
        // edit that adds cells moves), of a resolution on this graph.
        if again.qlog.nets().ne(self.qlog.nets()) {
            return Err(differs("the nets the lookups returned"));
        }
        if again.qlog.port_numbers() != self.qlog.port_numbers() {
            return Err(differs("the ports the lookups returned"));
        }
        // The diagnostics are part of the result: a note that appears or goes with a new name
        // is a change the tables do not show.
        if notes_of(&again.res_diags) != self.res_notes {
            return Err(differs("the diagnostics of the resolution"));
        }
        if notes_of(&again.trace_diags) != self.trace_notes {
            return Err(differs("the diagnostics of the clock network"));
        }
        self.check_derived(&again)
    }

    /// Derives again from the resolution `again` (equal to the kept one) what the build derives
    /// from it, with the functions of the build, and compares with what this timer holds: the
    /// ranges of the I/O delays, the flags of the endpoints that are timed, the notes of the
    /// resolution and the note of the endpoints with no capture clock (up to the names, which
    /// follow the order of the endpoints). The clock network is the timer's own: the trace of
    /// `again` dropped its network.
    ///
    /// # Errors
    /// `TIM0613` naming the first table that differs.
    fn check_derived(&self, again: &Again) -> Result<(), Diagnostic> {
        use crate::timer::{
            constrained_of, io_delay_ranges, loose_note, notes_of, resolution_notes,
        };
        let differs = |what: &str| {
            Diagnostic::new(
                crate::codes::DERIVED_MISMATCH,
                format!("{what} of the timer differs from one derived again from the resolution"),
            )
        };
        let (ins, outs) = io_delay_ranges(&again.res);
        if ins != self.in_delays {
            return Err(differs("the ranges of the input delays"));
        }
        if outs != self.out_delays {
            return Err(differs("the ranges of the output delays"));
        }
        let tied: Vec<bool> = (0..self.graph.vertices())
            .map(|v| {
                self.tied
                    .contains(VertexId(u32::try_from(v).unwrap_or(u32::MAX)))
            })
            .collect();
        let constrained = constrained_of(
            &self.graph,
            &self.clk,
            &outs,
            &again.res,
            &self.endpoints,
            &tied,
        );
        if constrained != self.constrained {
            return Err(differs(
                "the flags of the endpoints that are timed (`constrained`)",
            ));
        }
        let notes = resolution_notes(
            again.res_diags.clone(),
            again.trace_diags.clone(),
            &again.res,
            &self.clk,
        );
        let held = self.build_notes.get(self.notes_res.clone()).unwrap_or(&[]);
        if notes_of(&notes) != notes_of(held) {
            return Err(differs("the notes of the resolution"));
        }
        // The names follow the order of the endpoints, so the note is compared up to them.
        let loose = (0..self.endpoints.len())
            .filter(|&i| !constrained[i] && !tied[self.endpoints[i].vertex.0 as usize])
            .count();
        let held = self
            .loose_noted
            .then(|| self.build_notes.get(self.notes_loose))
            .flatten();
        let upto = |m: &str| m.split("; first:").next().unwrap_or(m).to_owned();
        let derived = (loose > 0).then(|| loose_note(loose, ""));
        let same = match (&derived, held) {
            (None, None) => true,
            (Some(d), Some(h)) => d.code() == h.code() && upto(&d.message) == upto(&h.message),
            _ => false,
        };
        if !same {
            return Err(differs("the note of the endpoints with no capture clock"));
        }
        Ok(())
    }

    /// The check of the resolutions that edits kept or patched, once for all of them
    /// (`run.self_check`): when some edit since the last check kept or patched the resolution,
    /// one global resolution is compared with it (`Timer::check_resolution`). The timer must
    /// be up to date with `snap`. A step that patched a resolution takes
    /// [`Timer::check_patched`] instead, which includes this check.
    ///
    /// # Errors
    /// `TIM0609` when the kept resolution differs from the global one, `TIM0613` when a table
    /// derived from it does.
    pub fn check_kept_resolution(&mut self, snap: &Snapshot, job: &Job) -> Result<(), Diagnostic> {
        let done = self.stats.resolution_kept + self.stats.resolution_patched;
        if done <= self.kept_checked {
            return Ok(());
        }
        self.check_resolution(snap, job)?;
        self.kept_checked = done;
        Ok(())
    }

    /// The check at the end of a step (`run.self_check`) for a timer that is up to date with
    /// `snap` and `placement`: when an edit since the last check patched a resolution
    /// (`incr::patch_res`), a fresh build and a full update of the same design are compared
    /// with every value, arc delay and net cache (`Timer::check_full`, which includes the
    /// resolution check), after the partial mode ends and the pending propagation is run (the
    /// values the next reader gets); otherwise [`Timer::check_kept_resolution`]. One resolution
    /// check in either case. The marks of what was checked are kept across a rebuild, which leaves
    /// nothing to check.
    ///
    /// # Errors
    /// `TIM0601`, `TIM0602`, `TIM0603`, `TIM0609` or `TIM0613`.
    pub fn check_patched(
        &mut self,
        snap: &Snapshot,
        placement: &dyn PlacementView,
        para: &Estimator,
        job: &Job,
    ) -> Result<(), Diagnostic> {
        let patched = self.stats.resolution_patched;
        let refreshed = self.stats.clock_refreshes;
        if patched <= self.patch_checked && refreshed <= self.clock_checked {
            return self.check_kept_resolution(snap, job);
        }
        // The last read of the step may have left work pending (a forward-only read, the
        // partial mode, a sync nobody read): the check compares what the next reader gets.
        self.end_partial(job)?;
        self.update(job)?;
        self.check_full(snap, placement, para, job)?;
        self.patch_checked = patched;
        self.clock_checked = refreshed;
        self.kept_checked = self.stats.resolution_kept + patched;
        Ok(())
    }

    /// Compares every value, arc delay and net cache with a full recompute of `snap` by a
    /// fresh estimator and a fresh timer of the same configuration at `placement`, and every
    /// entry of `para` whose spec equals the fresh one with the fresh entry.
    fn check_full(
        &mut self,
        snap: &Snapshot,
        placement: &dyn PlacementView,
        para: &Estimator,
        job: &Job,
    ) -> Result<(), Diagnostic> {
        self.settle_notes()?;
        self.check_resolution(snap, job)?;
        let mut fresh_para = para.fresh();
        let mut fresh = self.fresh(snap, placement, &mut fresh_para, job, true)?;
        fresh.update_full(job)?;
        fresh.settle_notes()?;
        // A graph that split pins of pads has two vertices for such a pin and two nets for the
        // net of a pad: they are matched by `Graph::counterpart` and by their place among the
        // nets that a split added.
        if let Some(m) = self.graph_difference(&fresh) {
            return Err(Diagnostic::new(GRAPH_MISMATCH, m));
        }
        for s in 0..self.sv.len() {
            if let Some(m) = self.value_difference(&fresh, s) {
                return Err(Diagnostic::new(INCR_MISMATCH, m));
            }
            if let Some(m) = self.cache_difference(&fresh, s) {
                return Err(Diagnostic::new(CACHE_MISMATCH, m));
            }
            if let Some(m) = self.clock_difference(&fresh, s) {
                return Err(Diagnostic::new(crate::codes::CLOCK_MISMATCH, m));
            }
        }
        let held = |t: &Timer| {
            let mut rows: Vec<(String, String, u8, u8, u64)> = t
                .res
                .lat_index
                .annotations()
                .iter()
                .map(|r| {
                    (
                        t.name(r.vertex),
                        t.res.clocks[r.clock.0 as usize].name.clone(),
                        r.rf as u8,
                        r.el as u8,
                        r.value.to_bits(),
                    )
                })
                .collect();
            rows.sort();
            rows
        };
        if held(self) != held(&fresh) {
            return Err(Diagnostic::new(
                CACHE_MISMATCH,
                "the resolved latency annotations differ from those of a fresh build".to_owned(),
            ));
        }
        if let Some(nl) = self.src.as_netlist()
            && self.port_nets != crate::incr::dirty::PortIndex::new(nl.design())
        {
            return Err(Diagnostic::new(
                CACHE_MISMATCH,
                "the index of the ports by net differs from one made from the design".to_owned(),
            ));
        }
        if let Some(m) = para_difference(para, &fresh_para) {
            return Err(Diagnostic::new(CACHE_MISMATCH, m));
        }
        Ok(())
    }

    /// The first difference of the graph of this timer from that of `full`, a timer built
    /// fresh from the same design, with vertices matched by their source pin and nets by
    /// their name: the number of vertices, then for each vertex of `full` in order its level,
    /// its fan-in and its fan-out (the pins at the other end, the kind and model of each arc,
    /// whether it is disabled or cut, in order), then for each net of `full` its driver, its
    /// sinks in order and whether it is a constant. `None` when they are the same. A topology
    /// edit patches the graph in place, so it has another layout; this is what must not
    /// differ.
    #[must_use]
    #[allow(
        clippy::too_many_lines,
        reason = "the vertices, then the nets, in the order of the message"
    )]
    pub fn graph_difference(&self, full: &Timer) -> Option<String> {
        // An arc as the other end's pin, its kind with its model, its flags (disabled, by
        // constant propagation, cut), and for a net arc the root of its net.
        type ArcKey = (Pin, u8, Option<ArcModel>, bool, bool, bool, u32);
        let (g, fg) = (&self.graph, &full.graph);
        let both = |what: String, a: &dyn std::fmt::Debug, b: &dyn std::fmt::Debug| {
            Some(format!(
                "{what} is {a:?} in the patched graph and {b:?} in a fresh build"
            ))
        };
        if g.pad_nets != fg.pad_nets {
            return both(
                "the nets that a split added".to_owned(),
                &g.pad_nets,
                &fg.pad_nets,
            );
        }
        if g.live() != fg.live() || g.nets.driver.len() != fg.nets.driver.len() {
            return both(
                "the number of vertices and nets".to_owned(),
                &(g.live(), g.nets.driver.len()),
                &(fg.live(), fg.nets.driver.len()),
            );
        }
        if g.derived != fg.derived {
            return both(
                "whether constants were propagated".to_owned(),
                &g.derived,
                &fg.derived,
            );
        }
        let root = |g: &crate::graph::Graph, n: u32| {
            g.nets.name_id.get(n as usize).copied().unwrap_or(NONE)
        };
        let key = |g: &crate::graph::Graph, a: usize, end: u32| -> ArcKey {
            let (k, m, net) = match g.arcs.kind[a] {
                ArcKind::Net(n) => (0, None, root(g, n.0)),
                ArcKind::Cell(m) => (1, Some(g.models[m as usize]), NONE),
                ArcKind::Check(m) => (2, Some(g.models[m as usize]), NONE),
            };
            (
                pin_role(g, end),
                k,
                m,
                g.arcs.disabled[a],
                g.prop_off
                    .binary_search(&u32::try_from(a).unwrap_or(u32::MAX))
                    .is_ok(),
                g.arcs.cut[a],
                net,
            )
        };
        let row = |g: &crate::graph::Graph, v: usize, out: bool| -> Vec<ArcKey> {
            let r = if out { g.fanout.row(v) } else { g.fanin.row(v) };
            r.iter()
                .map(|a| {
                    let ai = a.0 as usize;
                    key(g, ai, if out { g.arcs.to[ai] } else { g.arcs.from[ai] })
                })
                .collect()
        };
        for w in 0..fg.vertices() {
            if !fg.is_live(vid(w).0) {
                continue;
            }
            let Some(v) = g
                .counterpart(fg, u32::try_from(w).unwrap_or(NONE))
                .map(|v| v as usize)
            else {
                return both(
                    format!("the vertex of `{}`", full.name(vid(w))),
                    &None::<u32>,
                    &w,
                );
            };
            let name = || format!("vertex `{}`", full.name(vid(w)));
            if g.vlevel[v] != fg.vlevel[w] {
                return both(
                    format!("the level of {}", name()),
                    &g.vlevel[v],
                    &fg.vlevel[w],
                );
            }
            // The flags a topology edit keeps by rule, not by a walk.
            for (what, mine, fresh) in [
                (
                    "the flag that it reaches a clock pin",
                    self.clk_reach.contains(vid(v)),
                    full.clk_reach.contains(vid(w)),
                ),
                (
                    "the flag that only constant nets reach it",
                    self.tied.contains(vid(v)),
                    full.tied.contains(vid(w)),
                ),
                (
                    "the flag that an output of a latch reaches it",
                    self.reach.reached_by_latch(vid(v).0),
                    full.reach.reached_by_latch(vid(w).0),
                ),
                (
                    "the flag that it reaches the data pin of a latch",
                    self.reach.reaches_any(vid(v).0),
                    full.reach.reaches_any(vid(w).0),
                ),
                (
                    "the flag that it reaches the data pin of a fed latch",
                    self.reach.reaches_fed(vid(v).0),
                    full.reach.reaches_fed(vid(w).0),
                ),
                (
                    "the flag that it holds a constant",
                    g.const_pins.binary_search(&vid(v).0).is_ok(),
                    fg.const_pins.binary_search(&vid(w).0).is_ok(),
                ),
                (
                    "the case value on it as a sink",
                    g.sink_const.binary_search(&vid(v).0).is_ok(),
                    fg.sink_const.binary_search(&vid(w).0).is_ok(),
                ),
            ] {
                if mine != fresh {
                    return both(format!("{what} of {}", name()), &mine, &fresh);
                }
            }
            let (mine, fresh) = (root(g, self.drives[v]), root(fg, full.drives[w]));
            if mine != fresh {
                return both(
                    format!("the root of the net {} drives", name()),
                    &mine,
                    &fresh,
                );
            }
            for out in [false, true] {
                let (a, b) = (row(g, v, out), row(fg, w, out));
                if a != b {
                    let side = if out { "fan-out" } else { "fan-in" };
                    return both(format!("the {side} of {}", name()), &a, &b);
                }
            }
        }
        let by_name = net_names(g);
        let pin = |g: &crate::graph::Graph, v: u32| (v != NONE).then(|| pin_role(g, v));
        for m in 0..fg.nets.driver.len() {
            let name = || format!("net `{}`", full.src.names().net(fg.nets.name_id[m]));
            let Some(n) = counterpart_net(g, fg, &by_name, m) else {
                return both(name(), &None::<u32>, &m);
            };
            // The order of the nets is that of a fresh build: readers go through them by index.
            if n != m {
                return both(format!("the index of {}", name()), &n, &m);
            }
            let mine = (
                pin(g, g.nets.driver[n]),
                g.nets
                    .sinks
                    .row(n)
                    .iter()
                    .map(|&s| pin(g, s))
                    .collect::<Vec<_>>(),
                g.nets.tie[n],
                g.nets.val[n],
            );
            let theirs = (
                pin(fg, fg.nets.driver[m]),
                fg.nets
                    .sinks
                    .row(m)
                    .iter()
                    .map(|&s| pin(fg, s))
                    .collect::<Vec<_>>(),
                fg.nets.tie[m],
                fg.nets.val[m],
            );
            if mine != theirs {
                return both(
                    format!("the driver, sinks, constant and value of {}", name()),
                    &mine,
                    &theirs,
                );
            }
        }
        if let (Some(a), Some(b)) = (self.src.as_netlist(), full.src.as_netlist())
            && let Some(m) = a.numbering_difference(b)
        {
            return Some(format!("{m} in the patched source and a fresh one"));
        }
        None
    }

    /// The first value that differs from `full`: the tags, then each vertex in the order of
    /// `full` (its tags, arrivals, required times and slews), then the rounds of the latch
    /// iteration and the notes. Vertices are matched by their source pin, since a topology
    /// edit lays out the graph otherwise than a fresh build.
    #[allow(
        clippy::too_many_lines,
        reason = "one comparison per kind of value, in the order of the message"
    )]
    fn value_difference(&self, full: &Timer, s: usize) -> Option<String> {
        let both = |what: String, a: &dyn std::fmt::Debug, b: &dyn std::fmt::Debug| {
            Some(format!(
                "{what} is {a:?} incrementally and {b:?} in a full recompute"
            ))
        };
        if self.graph.live() != full.graph.live() {
            return both(
                "the number of vertices".to_owned(),
                &self.graph.live(),
                &full.graph.live(),
            );
        }
        for id in 0..self.sv[s].tags.len().max(full.sv[s].tags.len()) {
            let id = TagId(u32::try_from(id).unwrap_or(u32::MAX));
            if self.sv[s].tags.get(id) != full.sv[s].tags.get(id) {
                return both(
                    format!("tag {}", id.0),
                    &self.sv[s].tags.get(id),
                    &full.sv[s].tags.get(id),
                );
            }
        }
        for w in 0..full.graph.vertices() {
            if !full.graph.is_live(vid(w).0) {
                continue;
            }
            let Some(v) = self
                .graph
                .counterpart(&full.graph, u32::try_from(w).unwrap_or(NONE))
                .map(|v| v as usize)
            else {
                return both(
                    format!("the vertex of `{}`", full.name(vid(w))),
                    &None::<u32>,
                    &w,
                );
            };
            let name = || format!("vertex `{}`", self.name(vid(v)));
            if self.graph.vlevel[v] != full.graph.vlevel[w] {
                return both(
                    format!("the level of {}", name()),
                    &self.graph.vlevel[v],
                    &full.graph.vlevel[w],
                );
            }
            let (a, b) = (self.slots_in(s, vid(v)), full.slots_in(s, vid(w)));
            let (ta, tb) = (
                &self.sv[s].vals.tag_slots[a.clone()],
                &full.sv[s].vals.tag_slots[b.clone()],
            );
            if ta != tb {
                return both(format!("the tags of {}", name()), &ta, &tb);
            }
            for (k, (sa, sb)) in a.zip(b).enumerate() {
                for el in El::ALL {
                    for rf in Rf::ALL {
                        let (ia, ib) = (Values::time_ix(sa, el, rf), Values::time_ix(sb, el, rf));
                        for (what, xa, xb) in [
                            (
                                "arrival",
                                self.sv[s].vals.arrival[ia],
                                full.sv[s].vals.arrival[ib],
                            ),
                            (
                                "required time",
                                self.sv[s].vals.required[ia],
                                full.sv[s].vals.required[ib],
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
                    let (xa, xb) = (
                        self.sv[s].vals.slew[Values::slew_ix(v, el, rf)],
                        full.sv[s].vals.slew[Values::slew_ix(w, el, rf)],
                    );
                    if xa.to_bits() != xb.to_bits() {
                        return both(format!("the slew of {} ({el:?}, {rf:?})", name()), &xa, &xb);
                    }
                }
            }
        }
        if self.sv[s].latch_rounds != full.sv[s].latch_rounds {
            return both(
                "the number of rounds of the latch iteration".to_owned(),
                &self.sv[s].latch_rounds,
                &full.sv[s].latch_rounds,
            );
        }
        let (na, nb): (Vec<String>, Vec<String>) = (
            self.sv[s].notes.iter().map(|d| format!("{d:?}")).collect(),
            full.sv[s].notes.iter().map(|d| format!("{d:?}")).collect(),
        );
        if na != nb {
            return both("the notes".to_owned(), &na, &nb);
        }
        None
    }

    /// The arc of this graph that is arc `a` of `full`: of the arcs between the same pins
    /// and of the same kind (net, cell or check), the one at the same place in the fan-out
    /// of the start, which is in source order in both graphs.
    #[allow(
        clippy::many_single_char_names,
        reason = "g and fg are the graphs, a and b arcs, u and v their ends, k a position"
    )]
    fn same_arc(&self, full: &Timer, a: usize) -> Option<usize> {
        let fg = &full.graph;
        let g = &self.graph;
        let class = |g: &crate::graph::Graph, b: usize| match g.arcs.kind[b] {
            ArcKind::Net(_) => 0,
            ArcKind::Cell(_) => 1,
            ArcKind::Check(_) => 2,
        };
        let (fu, fv) = (fg.arcs.from[a], fg.arcs.to[a]);
        let k = fg
            .fanout
            .row(fu as usize)
            .iter()
            .map(|b| b.0 as usize)
            .filter(|&b| fg.arcs.to[b] == fv && class(fg, b) == class(fg, a))
            .position(|b| b == a)?;
        let u = g.counterpart(fg, fu)?;
        let v = g.counterpart(fg, fv)?;
        g.fanout
            .row(u as usize)
            .iter()
            .map(|b| b.0 as usize)
            .filter(|&b| g.arcs.to[b] == v && class(g, b) == class(fg, a))
            .nth(k)
    }

    /// The first cache entry that differs from `full`: each arc of `full` (its model and its
    /// delays), then each net of `full` (its load and its wire model). Arcs are matched by
    /// their ends and kind, nets by their name.
    fn cache_difference(&self, full: &Timer, s: usize) -> Option<String> {
        let both = |what: String, a: &dyn std::fmt::Debug, b: &dyn std::fmt::Debug| {
            Some(format!(
                "{what} is {a:?} in the cache and {b:?} when computed from scratch"
            ))
        };
        let fg = &full.graph;
        for a in 0..fg.arcs.len() {
            let name = || {
                format!(
                    "arc {a} from `{}` to `{}`",
                    full.name(VertexId(fg.arcs.from[a])),
                    full.name(VertexId(fg.arcs.to[a]))
                )
            };
            let Some(b) = self.same_arc(full, a) else {
                return both(format!("the model of {}", name()), &None::<u32>, &a);
            };
            if let (ArcKind::Cell(m) | ArcKind::Check(m), ArcKind::Cell(n) | ArcKind::Check(n)) =
                (fg.arcs.kind[a], self.graph.arcs.kind[b])
            {
                let (ma, mb) = (self.graph.models[n as usize], fg.models[m as usize]);
                if ma != mb {
                    return both(format!("the model of {}", name()), &ma, &mb);
                }
            }
            let (da, db) = (self.sv[s].arc_delay.get(b), full.sv[s].arc_delay.get(a));
            if da.map(|x| x.map(|y| y.map(f64::to_bits)))
                != db.map(|x| x.map(|y| y.map(f64::to_bits)))
            {
                return both(format!("the delay of {}", name()), &da, &db);
            }
        }
        let by_name = net_names(&self.graph);
        for m in 0..fg.nets.driver.len() {
            let name = || format!("net `{}`", full.src.names().net(fg.nets.name_id[m]));
            let Some(n) = counterpart_net(&self.graph, fg, &by_name, m) else {
                return both(format!("the load of {}", name()), &None::<u32>, &m);
            };
            let (la, lb) = (
                format!("{:?}", self.sv[s].loads[n]),
                format!("{:?}", full.sv[s].loads[m]),
            );
            if la != lb {
                return both(format!("the load of {}", name()), &la, &lb);
            }
            if let Some(d) = self.bufnets.difference(n, &full.bufnets, m) {
                return Some(format!(
                    "the buffered-net row of {}: {d} in the patched timer and a fresh one",
                    name()
                ));
            }
            if let (Some(wa), Some(wb)) = (&self.wire, &full.wire) {
                // By bits, and not by where the wire came from: a fresh estimator has not seen
                // the edit that dropped a stored network.
                let same = match (&wa.nets[n], &wb.nets[m]) {
                    (None, None) => true,
                    (Some(x), Some(y)) => x.same_bits(y),
                    _ => false,
                };
                if !same {
                    let (xa, xb) = (format!("{:?}", wa.nets[n]), format!("{:?}", wb.nets[m]));
                    return both(format!("the wire model of {}", name()), &xa, &xb);
                }
            }
        }
        // Tables that name flat nets: by the root of the net.
        let root = |t: &Timer, n: u32| t.graph.nets.name_id.get(n as usize).copied();
        if let (Some(wa), Some(wb)) = (&self.wire, &full.wire) {
            let fa: Vec<_> = wa
                .fallbacks
                .iter()
                .map(|(n, f)| (root(self, *n), *f))
                .collect();
            let fb: Vec<_> = wb
                .fallbacks
                .iter()
                .map(|(n, f)| (root(full, *n), *f))
                .collect();
            if fa != fb {
                return both("the fallbacks of the wire models".to_owned(), &fa, &fb);
            }
        }
        if let (Some(a), Some(b)) = (self.src.as_netlist(), full.src.as_netlist())
            && let Some(m) = a.cache_difference(b)
        {
            return Some(format!("{m} in the patched source and a fresh one"));
        }
        None
    }
}

/// A pin as the graph has it: its source pin and what a split made of it (0 not split, 1 the
/// driver side of a bidirectional pin, 2 the end of a port).
type Pin = (crate::source::SrcPin, u8);

fn pin_role(g: &crate::graph::Graph, v: u32) -> Pin {
    let role = match g.shadows.binary_search_by_key(&v, |s| s.vertex) {
        Ok(i) => 1 + u8::from(g.shadows[i].end),
        Err(_) => 0,
    };
    (g.vertex_src[v as usize], role)
}

/// The nets of `g` that a split did not add, by the key of their name.
fn net_names(g: &crate::graph::Graph) -> BTreeMap<u32, usize> {
    g.nets
        .name_id
        .iter()
        .enumerate()
        .filter(|&(n, _)| !g.is_added_net(u32::try_from(n).unwrap_or(NONE)))
        .map(|(n, &id)| (id, n))
        .collect()
}

/// The net of `g` that is net `m` of `fg`, a graph of the same design: by its name, or for a
/// net that a split added the net that the split added at the same place for the same net.
fn counterpart_net(
    g: &crate::graph::Graph,
    fg: &crate::graph::Graph,
    by_name: &BTreeMap<u32, usize>,
    m: usize,
) -> Option<usize> {
    let m32 = u32::try_from(m).unwrap_or(NONE);
    match fg.pad_nets.binary_search_by_key(&m32, |&(_, added)| added) {
        Ok(i) => {
            let (parent, _) = fg.pad_nets[i];
            g.pad_nets
                .get(i)
                .filter(|&&(p, _)| p == parent)
                .map(|&(_, added)| added as usize)
        }
        Err(_) => by_name.get(&fg.nets.name_id[m]).copied(),
    }
}

/// The first entry of `para` that was built with the spec of an entry of `fresh` and differs
/// from it: an entry the estimator shares must be the model of its spec.
fn para_difference(para: &Estimator, fresh: &Estimator) -> Option<String> {
    for k in fresh.keys() {
        let (Some((a, fa)), Some((b, fb))) = (para.entry(k), fresh.entry(k)) else {
            continue;
        };
        if fa == fb && !a.same_bits(b) {
            return Some(format!(
                "the estimator entry of net {k} is {a:?} and {b:?} when computed from scratch"
            ));
        }
    }
    None
}

#[cfg(test)]
thread_local! {
    /// A test hook, the mutation of a sync: the rank, among the dirty nets of a local update,
    /// of the net that the sync leaves out.
    pub(crate) static SKIP_DIRTY_NET: std::cell::Cell<Option<usize>> =
        const { std::cell::Cell::new(None) };
    /// Tests: the estimator of each timer the helpers below made, by estimator ID, so every
    /// sync of a timer gets the estimator it was built with, as an optimiser holds it.
    static PARAS: std::cell::RefCell<BTreeMap<u64, Estimator>> =
        const { std::cell::RefCell::new(BTreeMap::new()) };
}

#[cfg(test)]
impl Timer {
    /// Tests: the estimator the timer's cursor names, or a new one when it has none (a
    /// failed sync clears the cursor; the next sync builds again).
    fn take_para(&self) -> Estimator {
        self.para_at
            .and_then(|(id, _)| PARAS.with(|m| m.borrow_mut().remove(&id)))
            .unwrap_or_default()
    }

    fn put_para(p: Estimator) {
        PARAS.with(|m| m.borrow_mut().insert(p.id(), p));
    }

    /// Tests: what the estimator kept for the syncs of this timer did so far.
    pub(crate) fn para_stats(&self) -> crate::para::estimator::ParaStats {
        let p = self.take_para();
        let s = p.stats();
        Self::put_para(p);
        s
    }

    /// Tests: [`Timer::from_db`] on the committed placement of `db`; the estimator is kept for
    /// the syncs of the timer ([`Timer::sync_db`]).
    pub(crate) fn from_db_committed(
        db: &Db,
        knobs: &TimingKnobs,
        wire: &WireKnobs,
        job: &Job,
    ) -> Result<(Timer, Vec<Diagnostic>), Diagnostic> {
        let snap = db.snapshot();
        let at = craft_db::DesignPlacement::of(db.id(), &snap);
        let mut p = Estimator::new();
        let r = Timer::from_db(db, &at, &mut p, knobs, wire, job);
        Self::put_para(p);
        r
    }

    /// Tests: [`Timer::sync`] on the committed placement of `db` with the estimator of the
    /// timer.
    pub(crate) fn sync_db(&mut self, db: &Db, job: &Job) -> Result<(), Diagnostic> {
        let snap = db.snapshot();
        let at = craft_db::DesignPlacement::of(db.id(), &snap);
        let mut p = self.take_para();
        let r = self.sync(db, &at, &mut p, job);
        Self::put_para(p);
        r
    }

    /// Tests: [`Timer::check_patched`] at the committed placement of `db`, with the estimator of
    /// the timer.
    pub(crate) fn check_patched_db(&mut self, db: &Db, job: &Job) -> Result<(), Diagnostic> {
        let snap = db.snapshot();
        let at = craft_db::DesignPlacement::of(db.id(), &snap);
        let p = self.take_para();
        let r = self.check_patched(&snap, &at, &p, job);
        Self::put_para(p);
        r
    }

    /// Tests: [`Timer::locations_changed`] at the committed placement of `db`, with the
    /// estimator of the timer.
    pub(crate) fn locations_changed_db(&mut self, db: &Db) -> Result<(), Diagnostic> {
        let snap = db.snapshot();
        let at = craft_db::DesignPlacement::of(db.id(), &snap);
        let mut p = self.take_para();
        let r = self.locations_changed(&at, &mut p);
        Self::put_para(p);
        r
    }

    /// Tests: [`Timer::evaluate`] at the committed placement the timer was last synced to
    /// (the design the timer holds), with its estimator.
    pub(crate) fn evaluate_here(
        &mut self,
        mv: &crate::incr::cone::Move,
        cone_limit: u32,
        job: &Job,
    ) -> Result<crate::incr::cone::Delta, Diagnostic> {
        self.evaluate_here_in(crate::types::Scenario(0), mv, cone_limit, job)
    }

    /// [`Timer::evaluate_here`] in scenario `sc`.
    pub(crate) fn evaluate_here_in(
        &mut self,
        sc: crate::types::Scenario,
        mv: &crate::incr::cone::Move,
        cone_limit: u32,
        job: &Job,
    ) -> Result<crate::incr::cone::Delta, Diagnostic> {
        let (id, version) = self
            .place_at
            .ok_or_else(|| invariant("a timer at no placement"))?;
        let nl = self
            .src
            .as_netlist()
            .ok_or_else(|| invariant("a timer whose source is not a netlist"))?;
        let snap = Snapshot {
            design: nl.design().clone(),
            epoch: craft_db::Epoch(version),
        };
        let at = craft_db::DesignPlacement::of(id & !(1 << 63), &snap);
        let mut p = self.take_para();
        let r = self.evaluate(mv, sc, cone_limit, &at, &mut p, job);
        Self::put_para(p);
        r
    }

    /// Tests: [`Timer::evaluate_resizes`] at the committed placement the timer was last synced
    /// to, with its estimator.
    pub(crate) fn evaluate_resizes_here(
        &mut self,
        resizes: &[(craft_core::id::InstId, craft_core::id::LibCellId)],
        cone_limit: u32,
        job: &Job,
        stop: Option<&mut crate::incr::cone::StopAt<'_>>,
    ) -> Result<crate::incr::cone::Delta, Diagnostic> {
        let (id, version) = self
            .place_at
            .ok_or_else(|| invariant("a timer at no placement"))?;
        let nl = self
            .src
            .as_netlist()
            .ok_or_else(|| invariant("a timer whose source is not a netlist"))?;
        let snap = Snapshot {
            design: nl.design().clone(),
            epoch: craft_db::Epoch(version),
        };
        let at = craft_db::DesignPlacement::of(id & !(1 << 63), &snap);
        let mut p = self.take_para();
        let r = self.evaluate_resizes(
            resizes,
            crate::types::Scenario(0),
            cone_limit,
            (&at, &mut p),
            job,
            stop,
        );
        Self::put_para(p);
        r
    }

    /// Gives the first tag slot of vertex `v` another tag ID, so that the next computation of
    /// `v` finds other tags than its slots hold.
    pub(crate) fn corrupt_tag_slot(&mut self, v: VertexId) {
        let s = self.slots(v).start;
        let id = self.sv[self.cur].vals.tag_slots[s].0;
        self.sv[self.cur].vals.tag_slots[s] = TagId(u32::from(id == 0));
    }

    /// Swaps nets `a` and `b` with everything that names them (the net arcs, the drivers'
    /// nets, the loads and wire models), as a renumbering that kept the graph whole but left
    /// it in another order than a fresh build would.
    pub(crate) fn corrupt_net_order(&mut self, first: u32, second: u32) {
        let (one, two) = (first as usize, second as usize);
        let graph = &mut self.graph;
        graph.nets.name_id.swap(one, two);
        graph.nets.driver.swap(one, two);
        graph.nets.tie.swap(one, two);
        graph.nets.val.swap(one, two);
        let rows = (
            graph.nets.sinks.row(one).to_vec(),
            graph.nets.sinks.row(two).to_vec(),
        );
        graph.nets.sinks.set(one, rows.1);
        graph.nets.sinks.set(two, rows.0);
        for kind in &mut graph.arcs.kind {
            match *kind {
                ArcKind::Net(n) if n.0 == first => {
                    *kind = ArcKind::Net(crate::types::NetIdx(second));
                }
                ArcKind::Net(n) if n.0 == second => {
                    *kind = ArcKind::Net(crate::types::NetIdx(first));
                }
                _ => {}
            }
        }
        for net in &mut self.drives {
            if *net == first {
                *net = second;
            } else if *net == second {
                *net = first;
            }
        }
        self.sv[self.cur].loads.swap(one, two);
        if let Some(wire) = &mut self.wire {
            wire.nets.swap(one, two);
        }
    }

    /// Reverses the fan-out of vertex `v`, as a patch that put a new arc in the wrong place
    /// would.
    pub(crate) fn corrupt_fanout_order(&mut self, v: VertexId) {
        let mut row = self.graph.fanout.row(v.0 as usize).to_vec();
        row.reverse();
        self.graph.fanout.set(v.0 as usize, row);
    }

    /// Adds 1 ps to every delay of arc `a`, as a stale cache entry would. With `read`, the
    /// start of the arc is marked for the backward propagation, which then reads the entry.
    pub(crate) fn corrupt_arc_delay(&mut self, a: usize, read: bool) {
        let mut d = self.sv[self.cur].arc_delay.get(a);
        for x in d.iter_mut().flatten().flatten() {
            *x += 1.0;
        }
        self.sv[self.cur].arc_delay.set(a, d);
        if read {
            self.mark_bwd(self.graph.arcs.from[a]);
        }
    }
}

/// The vertices of the stage of an edit: reached from a start through the fan-out, and `beyond`
/// hops of the fan-out past a stop. A start that a path past a stop reached first still
/// expands without a limit, so adding a start never takes a vertex out of the stage.
pub(crate) fn stage_set(
    graph: &crate::graph::Graph,
    starts: &[VertexId],
    stops: &[VertexId],
    beyond: u32,
) -> BTreeSet<u32> {
    let stop: BTreeSet<u32> = stops.iter().map(|v| v.0).collect();
    let mut stage: BTreeSet<u32> = BTreeSet::new();
    // The hops left past a stop, per vertex: the most that any path to it leaves.
    let mut left: BTreeMap<u32, u32> = BTreeMap::new();
    // The vertices expanded with no limit: the starts, and what is reached from them before a stop.
    let mut open: BTreeSet<u32> = BTreeSet::new();
    let mut work: Vec<(u32, Option<u32>)> = starts
        .iter()
        .map(|v| (v.0, None))
        .filter(|&(v, _)| graph.is_live(v))
        .collect();
    while let Some((v, l)) = work.pop() {
        // `l` is the number of hops left when the path has passed a stop, else `None`.
        let l = if stop.contains(&v) {
            Some(l.map_or(beyond, |x| x.max(beyond)))
        } else {
            l
        };
        stage.insert(v);
        if let Some(x) = l {
            // A vertex expanded with no limit has all its fan-out in the stage already.
            let seen = left.get(&v).copied();
            if open.contains(&v) || seen.is_some_and(|y| y >= x) {
                continue;
            }
            left.insert(v, x);
            if x == 0 {
                continue;
            }
        } else if !open.insert(v) {
            // Reached with no limit once: a vertex first reached within `beyond` of a stop
            // (with a limit) still expands without one when it is a start.
            continue;
        }
        for a in graph.fanout.row(v as usize) {
            let to = graph.arcs.to[a.0 as usize];
            if graph.is_live(to) {
                work.push((to, l.map(|x| x - 1)));
            }
        }
    }
    stage
}
