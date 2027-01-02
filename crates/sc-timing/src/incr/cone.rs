//! `Timer::evaluate`: the effect of a move on a local cone, without committing it.
//!
//! An optimiser asks what a [`Move`] would do to the setup slack of the endpoints before it
//! changes the design. The answer comes from the cone of the move: the vertices whose inputs
//! the move changes and, from them, the vertices whose arrivals or slews then change, as far
//! as they change, cut at a limit. The timer brings itself up to date first. Then it patches
//! what the move touches (the arc models and the pin records of a resized instance, the loads
//! and the wire models of the nets on its pins) and computes the cone with the code of the
//! forward pass (`prop::fwd::eval`), level by level, in the order of `Graph::key`. The values
//! around the cone are its frozen boundary: the arrivals, slews and tags (exception states
//! included) of the vertices outside it are read as they are. No required time is computed:
//! the slack of an endpoint is its required time from its check rows
//! (`checks::flop::required_at`) minus its arrival, which only the cone moves.
//!
//! Every value the cone writes is saved first, and every table the patch touches too; they
//! are put back before `evaluate` returns, error or not, so the timer is bit for bit as it
//! was.
//!
//! A [`Move::Resize`] to a cell of the same shape equals the committed resize bit for bit when
//! the cone covers the whole effect (`Delta::truncated` is false): it is the same patch, the
//! same code and the same early stop as the incremental update. What it leaves out even then:
//! the time borrowing of latches is not iterated (the borrows of the update before are held,
//! so the departures of the latches are frozen), and the required times of the vertices behind
//! the cone are not computed, so an endpoint with fan-out (a latch data pin) reads the
//! required times behind it as they are.
//!
//! A [`Move::Buffer`] changes the topology, and the graph is not changed. The buffer and the
//! net behind it are a scratch overlay: the net keeps its driver and the sinks that stay with
//! the load and the wire model of the net with the buffer input in place of the sinks that
//! move (`prop::wire::hypothetical_net` for a Steiner tree through the pin locations and the
//! point of the buffer), and the moved sinks take the arrival through the buffer: net arc to
//! the buffer input, the buffer arc, and net arc from the buffer output (the functions of the
//! forward pass, `prop::fwd::sink_hop` and `cell_hop`). The cone goes on from there. What it
//! approximates against a committed buffer: the pin IDs that order the pins of the new nets
//! in a Steiner tree (a tie between equal trees may differ), the levels of the vertices
//! behind the buffer (the cone runs in the levels of the graph as it is, which is a valid
//! order), and the fallbacks of the models of the new nets (not recorded). Without a wire
//! model (`timing.wire = none`) it equals the committed buffer bit for bit, as a test pins.
//!
//! The statistic [`ConeStats`] compares the last evaluation of a move with the sync that
//! commits it.

#![allow(
    clippy::many_single_char_names,
    reason = "d is a driver, m a moved sink, j the journal, n a net, w a wire input, as in the passes"
)]

use std::collections::{BTreeMap, BTreeSet};

use craft_api::diag::Diagnostic;
use craft_core::geom::{Orient, Point};
use craft_core::id::{DpRegionId, InstId, LibCellId, NetId, PinId};
use craft_db::MasterRef;
use craft_db::library::{ArcKind as LibArcKind, Sense};
use craft_kernel::Job;

use crate::checks::flop::required_at;
use crate::codes::{
    MOVE_CELL_NOT_IN_CORNER, MOVE_CLOCK_AS_DATA, MOVE_NO_DATAPATH, MOVE_PROPAGATED_CLOCK,
    MOVE_SHAPE, MOVE_TAGS, MOVE_UNUSABLE,
};
use crate::delay::{ArcModel, ArcRec, PinThr};
use crate::graph::{ArcKind, NONE, Values};
use crate::incr::dirty::{plain, same_shape};
use crate::para::{Estimator, Placed};
use crate::path::{Acc, TNS_SCALE};
use crate::prop::fwd::{
    Split, cell_hop, drive_resistance, drive_shape, eval_reusing_into, id_row, sink_hop_with,
    slots, timer_slews,
};
use crate::prop::wire::{HypoPin, NetWire, hypothetical_net_replacing, sink_caps};
use crate::prop::{ArcDelay, Arr, NAN_ARR, NetLoad, VInfo, VOut, exc, merge_into, out_edges};
use crate::source::netlist::NetlistSource;
use crate::source::{PinKind, SrcPin};
use crate::timer::{Timer, invariant, net_load, sinks_load};
use crate::types::{El, Rf, Scenario, VertexId};
use crate::wire::Fallback;
use crate::wire::ceff::arc_resistance;
use crate::wire::pi::Pi;
use crate::wire::shape_cache::arc_shape;
use craft_db::PlacementView;
use sc_steiner::Lut;
use std::cmp::Reverse;
use std::collections::BinaryHeap;
use std::sync::Arc;

/// A change to the design that an optimiser asks the timer to judge before it commits it.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Move {
    /// Instance `inst` takes library cell `to`, a cell that times like its own
    /// ([`same_shape`]).
    Resize {
        /// The instance.
        inst: InstId,
        /// The new cell.
        to: LibCellId,
    },
    /// A buffer of `cell` at `at` takes `sinks` off `net`: the net keeps its driver and the
    /// other sinks and the input of the buffer, and the buffer drives a new net with `sinks`.
    Buffer {
        /// The net.
        net: NetId,
        /// The buffer cell: one input, one output, one positive unate combinational arc.
        cell: LibCellId,
        /// The sink pins that move behind the buffer.
        sinks: Vec<PinId>,
        /// Where the buffer is placed: the lower-left corner of its bounding box, as
        /// `Txn::place` takes it, with orientation `N`.
        at: Point,
    },
    /// Candidate `candidate` of a datapath region; the timer has no datapath source yet, so it
    /// is `TIM0604`.
    SwapCandidate {
        /// The region.
        region: DpRegionId,
        /// The candidate.
        candidate: u32,
    },
}

/// What a move does to the setup slack of the endpoints it reaches.
#[derive(Clone, Debug, PartialEq)]
pub struct Delta {
    /// The endpoints whose setup slack changes, in the order of `Graph::key`, with the change
    /// by edge at the endpoint (new minus old, `-0.0` written as `0.0`; the worst over the
    /// tags of the endpoint, as `Timer::slack`). The IDs are those of the timer when the move was
    /// evaluated: a sync or a full update may renumber the graph, so a caller that reads them
    /// after one holds `Timer::vertex_key` of each and reads it back with `Timer::key_vertex`.
    pub endpoints: Vec<(VertexId, [f64; 2])>,
    /// The change of the worst setup slack over the timed endpoints the cone reached: the
    /// worst after minus the worst before. It is the change of the design's WNS when the
    /// worst endpoint is among them. 0 when the cone reached none.
    pub wns: f64,
    /// The change of the total negative setup slack over the same endpoints (the sums in fixed
    /// point at `TNS_SCALE`, as `Timer::wns_tns`). It is the change of the design's TNS when
    /// the cone covers the whole effect.
    pub tns: f64,
    /// The cone does not show the whole effect: it was cut at the limit and the vertices
    /// behind the cut are not computed, or it reached a latch output, which holds its
    /// departure (the time borrowing is not iterated).
    pub truncated: bool,
    /// The times at which an ideal clock starts as data are held: a resized cell loads a net on
    /// the way of the clock to such a pin (`ClockNet::to_data`; the net that drives every register
    /// and an output port through a buffer, say), and its pin has another capacitance there, or
    /// it loads the data net that such a pin drives itself (a gate output), which has wires. The
    /// cone does not run the clock pre-pass, so the change of the delay of that net is
    /// not in the answer: an endpoint that only the clock as data reaches is missing, and one
    /// behind it counts the rest of the move alone. Every other endpoint is as the commit makes
    /// it. The answer is usable, unlike a `truncated` one; the timer has the real values after
    /// the sync of the commit.
    pub clock_held: bool,
}

/// How often the cone of a move agreed with the commit of that move. The comparison covers
/// the endpoints the cone reached only: an endpoint it did not reach is not checked, so a
/// cone that is `truncated` can agree and still have missed a change. `truncated` counts
/// those samples; read the agreement of the others and of these apart. A sample with
/// `Delta::clock_held` says nothing by a difference behind a start of a clock as data, so it is
/// counted in `clock_held` and never in `disagreed`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ConeStats {
    /// Moves that were evaluated and then committed, one commit each, and compared.
    pub evaluated: u64,
    /// Of those: the committed slack changes of the endpoints the cone reached differ from the
    /// evaluated ones in some bit.
    pub disagreed: u64,
    /// Of those: the evaluation was `Delta::truncated`.
    pub truncated: u64,
    /// Of those: the evaluation was `Delta::clock_held`. They are not in `disagreed`.
    pub clock_held: u64,
}

/// An endpoint a cone reached: where it is, its setup slack before the move, and the
/// evaluated change of that slack as bits.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Reach {
    /// The source pin of a cell pin, or the index of a port: the IDs of the ports follow the
    /// pin rows, so a buffer that adds two pin rows moves them.
    pub(crate) pin: u32,
    pub(crate) port: bool,
    pub(crate) old: [f64; 2],
    pub(crate) pred: [u64; 2],
}

/// The last evaluation of a move since the last sync.
#[derive(Clone, Debug)]
pub(crate) struct Evaluated {
    pub(crate) reached: Vec<Reach>,
    pub(crate) truncated: bool,
    pub(crate) clock_held: bool,
}

/// The comparison of the evaluation of one move with its commit, made when the update after
/// the sync that saw the commit ends: the endpoints the cone reached.
#[derive(Clone, Debug)]
pub(crate) struct ConeCheck {
    reached: Vec<Reach>,
    truncated: bool,
    clock_held: bool,
}

/// An entry of the frontier: the key of the vertex, the vertex and whether it computes in full.
type FrontierEntry = ((u32, SrcPin, bool), u32, bool);

/// The buffers of the walk of a cone, kept by the timer between evaluations: cleared, never
/// freed, so a trial allocates for what it holds beyond the largest cone so far. The peak is
/// that of the largest cone. The results are placed in the order of the vertex IDs and the
/// frontier is taken in the order of `Graph::key`, whatever the buffers held before.
#[derive(Default)]
pub(crate) struct ConeScratch {
    /// The frontier, `(key, vertex, computes in full)`, smallest first.
    frontier: BinaryHeap<Reverse<FrontierEntry>>,
    /// The vertices of the level, with whether each computes in full.
    batch: Vec<(u32, bool)>,
    /// The vertices computed from the graph, and whether each reads its stored delays.
    plain: Vec<u32>,
    reuse: Vec<bool>,
    /// The sinks that move behind the buffer.
    moved: Vec<u32>,
    /// The results, plain vertices first.
    outs: Vec<VOut>,
    /// The vertex of each result and its place in `outs`, sorted.
    order: Vec<(u32, usize)>,
}

impl ConeScratch {
    /// Moves the vertices of `level` from the frontier to `batch`, each once: a vertex
    /// computes in full when one of its entries does.
    fn take_level(&mut self, level: u32) {
        self.batch.clear();
        while let Some(&Reverse((key, v, full))) = self.frontier.peek() {
            if key.0 != level {
                break;
            }
            self.frontier.pop();
            match self.batch.last_mut() {
                Some(last) if last.0 == v => last.1 |= full,
                _ => self.batch.push((v, full)),
            }
        }
    }
}

/// The values a cone wrote and the tables it patched, as they were.
#[derive(Default)]
struct Journal {
    verts: Vec<Saved>,
    models: Vec<(usize, ArcModel)>,
    info: Vec<(usize, VInfo)>,
    loads: Vec<(usize, NetLoad)>,
    wire: Vec<(usize, Option<Arc<NetWire>>)>,
    fallbacks: Option<Vec<(u32, Fallback)>>,
    /// The table of the buffered-net model before a trial changed it, and the slots of the
    /// nets of the trial.
    bufnets: Option<crate::para::BufMark>,
    buf_slots: Vec<(usize, u32)>,
    /// The scratch masters of the estimator, which a resize sets for the locations of the
    /// pins, as they were.
    masters: Vec<(InstId, Option<MasterRef>)>,
    /// A resize of the trial changes the load of a net on the way of an ideal clock
    /// to a pin where it is data ([`Delta::clock_held`]). Nothing to put back.
    clock_held: bool,
}

/// The values of one vertex before the cone wrote them.
struct Saved {
    v: usize,
    lo: usize,
    arrival: Vec<f64>,
    slew: [f64; 4],
    arcs: Vec<(usize, ArcDelay)>,
}

/// The buffer of a [`Move::Buffer`] between the driver and the sinks that move.
struct Hop {
    driver: u32,
    /// The moved sinks and the place of each among the sinks of the net behind the buffer.
    moved: BTreeMap<u32, usize>,
    rec: ArcRec,
    in_thr: PinThr,
    out_thr: PinThr,
    /// The model of the net in front of the buffer, with the buffer input as its last sink.
    front: Option<NetWire>,
    buf_ix: usize,
    /// The model of the net behind the buffer.
    back: Option<NetWire>,
    /// The load of the net behind the buffer.
    back_load: NetLoad,
}

/// The stop of [`Timer::evaluate_resizes`]: asked with an endpoint, its setup slack before by
/// edge and the change of it by edge; `true` ends the cone.
pub type StopAt<'a> = dyn FnMut(VertexId, [f64; 2], [f64; 2]) -> bool + 'a;

/// What a cone is asked for: one move, or a set of resizes taken together.
enum Trial<'a> {
    One(&'a Move),
    Resizes(&'a [(InstId, LibCellId)]),
}

/// The vertices a resize seeds the cone with and the endpoints whose check it changes.
type Touched = (BTreeSet<u32>, BTreeSet<u32>);

/// What a cone found before it is put back.
#[derive(Default)]
struct Raw {
    /// The setup slack by edge of each timed endpoint the cone reached, by endpoint index.
    news: Vec<(u32, [f64; 2])>,
    truncated: bool,
    /// The stop of the caller ended the cone.
    stopped: bool,
    /// The endpoints already handed to the stop.
    told: BTreeSet<u32>,
}

impl Raw {
    /// A cone its stop ended: no endpoint is read, and `told` were handed to the stop.
    fn stopped(told: BTreeSet<u32>) -> Raw {
        Raw {
            news: Vec::new(),
            truncated: true,
            stopped: true,
            told,
        }
    }
}

/// Puts the journal back when it is dropped, so a panic in a cone leaves the timer as it was.
struct Restore<'a> {
    t: &'a mut Timer,
    para: &'a mut Estimator,
    j: Journal,
}

impl Drop for Restore<'_> {
    fn drop(&mut self) {
        let j = std::mem::take(&mut self.j);
        self.t.restore(j, self.para);
    }
}

#[cfg(test)]
thread_local! {
    /// A test hook: panic when the cone starts the level of this index.
    pub(crate) static PANIC_AT_LEVEL: std::cell::Cell<Option<usize>> =
        const { std::cell::Cell::new(None) };
    /// A test hook: this bound in place of [`POOL_FROM`].
    pub(crate) static POOL_FROM_TEST: std::cell::Cell<Option<usize>> =
        const { std::cell::Cell::new(None) };
}

/// The number of vertices from which a level of the cone of a move is split over the pool;
/// with fewer, the calling thread computes them all.
///
/// Why a bound: a call into the pool wakes its threads, and that costs the same whatever the
/// work is. A level of a cone holds a few vertices, so the wake costs more than the level.
/// With no bound the area recovery of the remap, one cone a candidate, took 2.1 s on one
/// thread and 4.2 s on 16 threads with 33 s of CPU time (Ibex, ASAP7, 700 ps); with the bound
/// it takes 2.0 s on one thread and 2.2 s on 16.
///
/// Why this value: it is the threshold of the kernel for a wave on the calling thread
/// (`craft_kernel::INLINE_WAVE`, 1024 vertices), tuned in one place. For the cone it is the
/// smallest bound of the sweep (256, 512, 1024, 2048, 4096, never) at which the CPU time of the
/// recovery is level on both designs, so a wider level, whose work is worth the wake, stays on
/// the pool. The numbers are on the design page "Incremental timing".
///
/// A constant, so the split never depends on the thread count, and the values do not depend
/// on the split. The serial part is bounded by the constant times the work of one vertex for
/// each level. The forward pass of the local update has no such bound (`eval_reusing`): its
/// levels are worth the pool in the delay modes with wires.
const POOL_FROM: usize = craft_kernel::INLINE_WAVE;

/// [`POOL_FROM`] for a timer with a wire model (`wired`): there a vertex that computes in full
/// solves its stage on the wire (the effective capacitance, the driver waveform, the sink
/// waveforms), about 25 microseconds a vertex on Ibex with ASAP7, so a level of a few vertices
/// is worth the wake that a level of table lookups is not. The cones of the area recovery on
/// the placed timer have about 55 vertices a level; with the bound at 1024, 128 and 16 the
/// phase took 251, 155 and 78 s on ASAP7 and 63, 56 and 40 s on sky130 (Ibex, 16 threads, one
/// host), for 1.0, 1.2 and 1.5 times the CPU time on ASAP7 and 1.0, 1.5 and 3.0 times on
/// sky130. The measurement is on the design page of the placed area recovery. A constant: the
/// split never depends on the thread count.
const POOL_FROM_WIRED: usize = 16;

/// The bound of the pool for a cone: [`POOL_FROM`], [`POOL_FROM_WIRED`] with a wire model, or
/// the bound a test set.
fn pool_from(wired: bool) -> usize {
    #[cfg(test)]
    if let Some(n) = POOL_FROM_TEST.with(std::cell::Cell::get) {
        return n;
    }
    if wired { POOL_FROM_WIRED } else { POOL_FROM }
}

/// The change from `old` to `new` of a slack, `-0.0` written as `0.0`; 0 for an edge with no
/// slack on either side.
fn slack_delta(old: f64, new: f64) -> f64 {
    if old.is_finite() || new.is_finite() {
        (new - old) + 0.0
    } else {
        0.0
    }
}

fn bits2(a: [f64; 2]) -> [u64; 2] {
    a.map(f64::to_bits)
}

impl Timer {
    /// The cone limit the knob `timing.cone_limit` sets, for callers of [`Timer::evaluate`].
    #[must_use]
    pub fn cone_limit(&self) -> u32 {
        u32::try_from(self.knobs.cone_limit).unwrap_or(u32::MAX)
    }

    /// How the evaluated moves compared with their commits, on the endpoints each cone reached
    /// (an endpoint it did not reach is not compared; `ConeStats::truncated` counts the
    /// samples whose cone was cut or held a latch output). A comparison is made when the
    /// update after the sync that saw one move committed (alone, in one sync) ends, so call
    /// [`Timer::update`] first.
    #[must_use]
    pub fn cone_stats(&self) -> ConeStats {
        self.cone_stats
    }

    /// The change of the setup slack of the endpoints that `mv` would make, from the cone of
    /// the move cut at `cone_limit` vertices (in the order of level, then source pin). The
    /// timer is brought up to date first; its values, tables and caches are as they were when
    /// this returns, error or not. The move is kept (with its answer) until the next sync, for
    /// [`Timer::cone_stats`]. The wire models of the move are at the positions of `placement`
    /// (the one of the last sync) with the scratch masters of `para`, which are put back too;
    /// they are scratch models: nothing of the estimator's entries changes.
    ///
    /// Charges `job` one unit per vertex of the cone, before the vertex is computed.
    ///
    /// The cone is timed in scenario `sc`: its corner's tables and its values. A slack change
    /// has no minimum over scenarios (the minimum of the changes is not the change of the
    /// minimum), so [`Scenario::WORST`] is refused. The answer is kept per scenario for
    /// [`Timer::cone_stats`].
    ///
    /// # Errors
    /// `TIM0001` for [`Scenario::WORST`] or a scenario the timer does not have; `TIM0806` for a
    /// resize or buffer to a cell that a corner of a scenario lacks (any scenario, not only `sc`);
    /// `TIM0604` for [`Move::SwapCandidate`]; `TIM0612` for a [`Move::Buffer`] on a timer with
    /// the buffered-net model; `TIM0605` for a resize to a cell of another
    /// shape; `TIM0606` for a move that names an instance, net, pin or cell it cannot use;
    /// `TIM0607` when the move changes the tags of a vertex; `TIM0611` for a move on a net of the
    /// network of a propagated clock; `TIM0615` for a buffer on, or a resize of a cell of, the
    /// way of an ideal clock to a pin where it is data (a cell that only loads it is evaluated,
    /// [`Delta::clock_held`]); `TIM0610` with a wire model for a
    /// placement other than the one of the timer's last build or sync; `TIM0401` for a pin of a changed
    /// net without a location under `timing.wire = steiner`; the errors of [`Timer::update`];
    /// `KRN0002` or `KRN0003` from the job.
    pub fn evaluate(
        &mut self,
        mv: &Move,
        sc: Scenario,
        cone_limit: u32,
        placement: &dyn PlacementView,
        para: &mut Estimator,
        job: &Job,
    ) -> Result<Delta, Diagnostic> {
        let s = self.one_scenario(sc)?;
        self.refuse_cell_a_corner_lacks(mv)?;
        self.with_scenario(s, |t| {
            t.evaluate_in(&Trial::One(mv), cone_limit, placement, para, job, None)
        })
    }

    /// [`Timer::evaluate`] for a set of resizes taken together: instance and new cell, each a
    /// [`Move::Resize`]. The answer is the change the commit of all of them in one transaction
    /// would make, from one cone whose seeds are those of every resize, so the work is the cone
    /// of the set and not the sum of the cones of its members. The timer is as it was when
    /// this returns. The set is not kept for [`Timer::cone_stats`], which compares single moves.
    /// An instance named twice takes the cell of its last entry. A set of one resize is that
    /// [`Move::Resize`], kept as [`Timer::evaluate`] keeps it. The placement and the estimator
    /// are those of [`Timer::evaluate`], given as one pair.
    ///
    /// `stop` is asked once for each endpoint whose setup slack the set changes, with the
    /// vertex, the slack before by edge and the change by edge (the values of a row of
    /// [`Delta::endpoints`]): an endpoint the cone computes as soon as its level is done, in
    /// the order of the levels and of the vertex IDs in a level, the endpoints whose check
    /// alone changed at the end. When it answers `true` the cone ends there: the work is the
    /// cone up to that endpoint, the answer has no endpoints and is `truncated`, and nothing
    /// is kept. A caller that refuses a set for one endpoint so pays for the cone up to it.
    /// The slack handed to the stop is final only when no vertex the cone computes later is
    /// read by the check of that endpoint, so a stop is for resizes of cells with no pin on
    /// a propagated clock (a resize of one is `TIM0611` anyway).
    ///
    /// Serial: the cone writes into the timer and puts it back, so one timer evaluates one set
    /// at a time; a level of the cone at or above the bound of the pool is computed in parallel.
    ///
    /// # Errors
    /// As [`Timer::evaluate`] for a resize, for the first resize of the set that has one.
    pub fn evaluate_resizes(
        &mut self,
        resizes: &[(InstId, LibCellId)],
        sc: Scenario,
        cone_limit: u32,
        (placement, para): (&dyn PlacementView, &mut Estimator),
        job: &Job,
        stop: Option<&mut StopAt<'_>>,
    ) -> Result<Delta, Diagnostic> {
        let s = self.one_scenario(sc)?;
        for &(inst, to) in resizes {
            self.refuse_cell_a_corner_lacks(&Move::Resize { inst, to })?;
        }
        let one = match *resizes {
            [(inst, to)] => Some(Move::Resize { inst, to }),
            _ => None,
        };
        let trial = one.as_ref().map_or(Trial::Resizes(resizes), Trial::One);
        self.with_scenario(s, |t| {
            t.evaluate_in(&trial, cone_limit, placement, para, job, stop)
        })
    }

    /// Refuses a move to a cell that the corner of any scenario lacks (`TIM0806`): the answer
    /// would come from the corners that have it, and the next sync would fail with `TIM0801`.
    /// Work in the size of the move.
    fn refuse_cell_a_corner_lacks(&self, mv: &Move) -> Result<(), Diagnostic> {
        let (cell, what) = match mv {
            Move::Resize { inst, to } => (*to, format!("resize of instance {}", inst.raw())),
            Move::Buffer { net, cell, .. } => (*cell, format!("buffer on net {}", net.raw())),
            Move::SwapCandidate { .. } => return Ok(()),
        };
        let Some(nl) = self.src.as_netlist() else {
            return Ok(());
        };
        let d = nl.design();
        for s in &self.scenarios {
            let Some(k) = d.corners.iter().find(|c| c.name == s.corner) else {
                return Err(invariant(format!(
                    "scenario {} times corner {}, which the design does not have",
                    s.name, s.corner
                )));
            };
            if k.map.get(cell.raw() as usize).is_none_or(Option::is_none) {
                let name = d
                    .libs
                    .as_ref()
                    .map_or_else(|| cell.raw().to_string(), |l| l.master(cell).name.clone());
                return Err(Diagnostic::new(
                    MOVE_CELL_NOT_IN_CORNER,
                    format!(
                        "the {what} gives cell {name}, which corner {} of scenario {} lacks",
                        s.corner, s.name
                    ),
                ));
            }
        }
        Ok(())
    }

    /// The moves a cone cannot be asked for: a datapath candidate (`TIM0604`), a buffer on a
    /// timer with the buffered-net model (`TIM0612`), and any move at a placement other than
    /// the timer's (`TIM0610`).
    fn refuse_trial(
        &self,
        trial: &Trial<'_>,
        placement: &dyn PlacementView,
    ) -> Result<(), Diagnostic> {
        if let Trial::One(Move::SwapCandidate { region, candidate }) = trial {
            return Err(Diagnostic::new(
                MOVE_NO_DATAPATH,
                format!(
                    "candidate {candidate} of datapath region {region}: the timer has no \
                     datapath source to read it from"
                ),
            ));
        }
        // The cone times the split nets with their trees and the commit would select them, so
        // the answer would not be that of the commit.
        if self.buffered.is_some() && matches!(trial, Trial::One(Move::Buffer { .. })) {
            return Err(Diagnostic::new(
                crate::codes::BUFFERED_BUFFER_MOVE,
                "a buffer move cannot be evaluated on a timer with the buffered-net model \
                 (`timing.buffered`): the model stands for the buffers already",
            ));
        }
        // Without a wire model no position is read, so any placement gives the same answer.
        if self.wire_ctx.is_some() && self.place_at != Some((placement.id(), placement.version())) {
            return Err(Diagnostic::new(
                crate::codes::EVAL_PLACEMENT,
                format!(
                    "the move is evaluated at placement {} version {}; the timer is at {}",
                    placement.id(),
                    placement.version(),
                    self.place_at
                        .map_or("no placement".to_owned(), |(i, v)| format!(
                            "placement {i} version {v}"
                        ))
                ),
            ));
        }
        Ok(())
    }

    /// [`Timer::evaluate`] for the scenario in place (`cur`).
    fn evaluate_in(
        &mut self,
        trial: &Trial<'_>,
        cone_limit: u32,
        placement: &dyn PlacementView,
        para: &mut Estimator,
        job: &Job,
        mut stop: Option<&mut StopAt<'_>>,
    ) -> Result<Delta, Diagnostic> {
        self.refuse_trial(trial, placement)?;
        self.update(job)?;
        let (run, clock_held) = {
            let mut g = Restore {
                t: self,
                para,
                j: Journal::default(),
            };
            let run = g.t.run_cone(
                trial,
                cone_limit,
                (placement, &mut *g.para),
                job,
                &mut g.j,
                stop.as_deref_mut(),
            );
            (run, g.j.clock_held)
            // Dropped here, error or not: the journal is put back.
        };
        let raw = run?;
        let stopped = Delta {
            endpoints: Vec::new(),
            wns: 0.0,
            tns: 0.0,
            truncated: true,
            clock_held,
        };
        if raw.stopped {
            return Ok(stopped);
        }
        // The state is the one before: the old slack of each endpoint the cone reached.
        let mut rows: Vec<(VertexId, [f64; 2])> = Vec::new();
        let mut reached: Vec<Reach> = Vec::new();
        let (mut old_acc, mut new_acc) = (Acc::new(TNS_SCALE), Acc::new(TNS_SCALE));
        for &(ei, new) in &raw.news {
            let e = ei as usize;
            let old = self.setup_slack(e, Some(&self.sv[self.cur].init[e]));
            let delta = [slack_delta(old[0], new[0]), slack_delta(old[1], new[1])];
            for (acc, s) in [(&mut old_acc, old), (&mut new_acc, new)] {
                if s[0].is_finite() || s[1].is_finite() {
                    acc.add(s[0].min(s[1]) + 0.0)?;
                }
            }
            let v = self.endpoints[e].vertex;
            // An endpoint the cone did not hand to the stop: its check changed, not its
            // arrival.
            if delta.iter().any(|d| d.to_bits() != 0)
                && !raw.told.contains(&ei)
                && let Some(stop) = stop.as_deref_mut()
                && stop(v, old, delta)
            {
                return Ok(stopped);
            }
            let src = self.graph.vertex_src[v.0 as usize].0;
            let base = self
                .src
                .as_netlist()
                .map_or(u32::MAX, NetlistSource::pin_base);
            reached.push(Reach {
                pin: if src >= base { src - base } else { src },
                port: src >= base,
                old,
                pred: bits2(delta),
            });
            if delta.iter().any(|d| d.to_bits() != 0) {
                rows.push((v, delta));
            }
        }
        rows.sort_by_key(|r| self.graph.key(r.0.0));
        let wns = if old_acc.wns.is_finite() && new_acc.wns.is_finite() {
            (new_acc.wns - old_acc.wns) + 0.0
        } else {
            0.0
        };
        let delta = Delta {
            endpoints: rows,
            wns,
            tns: (new_acc.tns_ps() - old_acc.tns_ps()) + 0.0,
            truncated: raw.truncated,
            clock_held,
        };
        // A move the design already holds is not kept: nothing will commit it. A move
        // evaluated again replaces its earlier answer. A set is not kept: the comparison is
        // of single moves.
        let Trial::One(mv) = trial else {
            return Ok(delta);
        };
        let held = self
            .src
            .as_netlist()
            .is_some_and(|nl| holds(mv, nl.design()));
        if !held {
            self.last_eval.insert(
                (self.cur, (*mv).clone()),
                Evaluated {
                    reached,
                    truncated: delta.truncated,
                    clock_held,
                },
            );
        }
        Ok(delta)
    }

    /// Patches what `mv` touches, computes the cone and reads the new slack of the endpoints it
    /// reached. The journal has what to put back, whatever the outcome.
    fn run_cone(
        &mut self,
        trial: &Trial<'_>,
        limit: u32,
        (placement, para): (&dyn PlacementView, &mut Estimator),
        job: &Job,
        j: &mut Journal,
        stop: Option<&mut StopAt<'_>>,
    ) -> Result<Raw, Diagnostic> {
        let mv = match trial {
            Trial::One(mv) => *mv,
            Trial::Resizes(list) => {
                // Each resize patches its tables on top of those before it; the journal puts
                // them back newest first, so a net or a pin two of them touch ends as it was.
                let (mut seeds, mut ends) = (BTreeSet::new(), BTreeSet::new());
                for &(inst, to) in *list {
                    if let Some((s, e)) = self.prepare_resize(inst, to, placement, para, j)? {
                        seeds.extend(s);
                        ends.extend(e);
                    }
                }
                if seeds.is_empty() {
                    return Ok(Raw::default());
                }
                return self.propagate((seeds, ends), None, limit, job, j, stop);
            }
        };
        let (seeds, ends, hop) = match mv {
            Move::Resize { inst, to } => {
                match self.prepare_resize(*inst, *to, placement, para, j)? {
                    Some((seeds, ends)) => (seeds, ends, None),
                    None => return Ok(Raw::default()),
                }
            }
            Move::Buffer {
                net,
                cell,
                sinks,
                at,
            } => {
                let (seeds, hop) =
                    self.prepare_buffer(*net, *cell, sinks, *at, &para.placed(placement), j)?;
                (seeds, BTreeSet::new(), Some(hop))
            }
            Move::SwapCandidate { .. } => return Err(invariant("a swap reached the cone")),
        };
        self.propagate((seeds, ends), hop.as_ref(), limit, job, j, stop)
    }

    /// The resize of `inst` to `to`, as `apply` patches it into the timer: the cell of its
    /// pins, the models of their arcs, and the load and wire model of the nets on them. The
    /// seeds are its pins and the driver and sinks of those nets; the endpoints are those of
    /// the instance. `None` when the instance has the cell already.
    #[allow(
        clippy::too_many_lines,
        reason = "one step per table the resize patches"
    )]
    fn prepare_resize(
        &mut self,
        inst: InstId,
        to: LibCellId,
        placement: &dyn PlacementView,
        para: &mut Estimator,
        j: &mut Journal,
    ) -> Result<Option<Touched>, Diagnostic> {
        let bad = |m: String| Diagnostic::new(MOVE_UNUSABLE, m);
        let nl = self
            .src
            .as_netlist()
            .ok_or_else(|| invariant("a cone of a timer whose source is not a netlist"))?;
        let d = nl.design();
        if inst.raw() >= d.insts.len() || !d.insts.is_alive(inst) {
            return Err(bad(format!("{inst} is not an instance of the design")));
        }
        let name = || d.inst_name(inst).to_string();
        let verts: Vec<u32> = d
            .pins_of(inst)
            .into_iter()
            .filter_map(|p| self.graph.vertex(SrcPin(p.raw())))
            .collect();
        let Some(old) = verts.iter().find_map(|&v| self.info[v as usize].cell) else {
            return Err(bad(format!(
                "instance `{}` has no pin of a library cell in the timing graph",
                name()
            )));
        };
        let libs = d
            .libs
            .as_ref()
            .ok_or_else(|| invariant("a design with a netlist source has no library set"))?;
        if to.raw() as usize >= self.sv[self.cur].lib.cells.len() {
            return Err(bad(format!("{to} is not a library cell")));
        }
        if !same_shape(libs, &self.sv[self.cur].lib, old, to) {
            return Err(Diagnostic::new(
                MOVE_SHAPE,
                format!(
                    "instance `{}` of `{}` cannot become `{}`: the cells have other pins or \
                     arcs",
                    name(),
                    libs.master(old).name,
                    libs.master(to).name
                ),
            ));
        }
        if old == to {
            return Ok(None);
        }
        let way = self.way_sinks(&verts, &name)?;
        let (o, n) = (
            self.sv[self.cur].lib.cells[old.raw() as usize].arcs.start,
            self.sv[self.cur].lib.cells[to.raw() as usize].arcs.start,
        );
        let mut ends: BTreeSet<u32> = BTreeSet::new();
        let mut nets: BTreeSet<u32> = BTreeSet::new();
        for &v in &verts {
            let vi = v as usize;
            j.info.push((vi, self.info[vi]));
            self.info[vi].cell = Some(to);
            for &a in self.graph.fanin.row(vi) {
                if let ArcKind::Cell(m) | ArcKind::Check(m) = self.graph.arcs.kind[a.0 as usize]
                    && let ArcModel::Lib(x) = self.graph.models[m as usize]
                {
                    j.models.push((m as usize, self.graph.models[m as usize]));
                    self.graph.models[m as usize] = ArcModel::Lib(x - o + n);
                }
            }
            if self.ep_of[vi] != NONE {
                ends.insert(self.ep_of[vi]);
            }
            self.nets_of(v, &mut nets);
        }
        let mut seeds: BTreeSet<u32> = verts.iter().copied().collect();
        let list: Vec<u32> = nets.into_iter().collect();
        for &net in &list {
            let ni = net as usize;
            j.loads.push((ni, self.sv[self.cur].loads[ni]));
            self.sv[self.cur].loads[ni] = net_load(
                &self.graph,
                &self.sv[self.cur].lib,
                &self.res,
                &self.info,
                ni,
            );
            let driver = self.graph.nets.driver[ni];
            // A net of the ideal clock network has no wire model, and its pins have the ideal
            // arrival whatever the net.
            if driver != NONE && self.clk.is_member(VertexId(driver)) {
                continue;
            }
            if driver != NONE {
                seeds.insert(driver);
            }
            seeds.extend(self.graph.nets.sinks.row(ni).iter().copied());
        }
        // The pins of the new cell are elsewhere in the cell, and the wire model reads where.
        let old_master = para.swap_master(inst, Some(MasterRef::LibCell(to)));
        j.masters.push((inst, old_master));
        j.clock_held |= self.way_load_moves(&way, old, to);
        if let Some(m) = &self.wire {
            // The first patch of a trial saves them: a later resize of a set sees the
            // fallbacks of the scratch wires before it.
            if j.fallbacks.is_none() {
                j.fallbacks = Some(m.fallbacks.clone());
            }
            for &net in &list {
                j.wire.push((net as usize, m.nets[net as usize].clone()));
            }
        }
        if self.buffered.is_some() {
            if j.bufnets.is_none() {
                j.bufnets = Some(self.bufnets.mark());
            }
            for &net in &list {
                j.buf_slots
                    .push((net as usize, self.bufnets.slot_of(net as usize)));
            }
        }
        self.scratch_wire(&list, placement, para)?;
        Ok(Some((seeds, ends)))
    }

    /// The error of a move on the net that `driver` drives when the clock pre-pass reads that net,
    /// for `what` (the net, or the instance on it): the cone does not run the pre-pass, so it
    /// cannot give the effect of the move. `TIM0611` on the network of a propagated clock,
    /// `TIM0615` on the way of an ideal clock to a pin where it is data.
    fn pre_pass_net(&self, driver: u32, what: &dyn Fn() -> String) -> Option<Diagnostic> {
        let way = self.pre_pass_way(driver)?;
        let what = what();
        Some(if way {
            Diagnostic::new(
                MOVE_CLOCK_AS_DATA,
                format!(
                    "{what} on the way of an ideal clock to a pin where it is data, which the \
                     cone of a move does not time"
                ),
            )
        } else {
            Diagnostic::new(
                MOVE_PROPAGATED_CLOCK,
                format!(
                    "{what} on the network of a propagated clock, which the cone of a move does \
                     not time"
                ),
            )
        })
    }

    /// Whether the net that `driver` drives is read by the clock pre-pass only for an ideal clock
    /// that is data behind it; `None` for a net the pre-pass does not read.
    fn pre_pass_way(&self, driver: u32) -> Option<bool> {
        let v = VertexId(driver);
        (driver != NONE && self.clk.is_timed(v)).then(|| !self.clk.is_propagated(v))
    }

    /// The pins of `verts` (the pins of the instance that `name` names) that load a net on the
    /// way of an ideal clock to a pin where it is data, each with its net, and are no part of the
    /// way: an input pin that is not on it (`ClockNet::to_data`) and where no clock is data, such
    /// as the clock pin of a register. A resize changes such a net by the load of the pin alone.
    ///
    /// # Errors
    /// `TIM0611` for a pin on a net of the network of a propagated clock; `TIM0615` for a pin that
    /// is on the way itself (it drives the net, the clock goes on behind it or is data there).
    fn way_sinks(
        &self,
        verts: &[u32],
        name: &dyn Fn() -> String,
    ) -> Result<Vec<(u32, u32)>, Diagnostic> {
        let mut out = Vec::new();
        for &v in verts {
            let mut touched: BTreeSet<u32> = BTreeSet::new();
            self.nets_of(v, &mut touched);
            for net in touched {
                let driver = self.graph.nets.driver[net as usize];
                let Some(way) = self.pre_pass_way(driver) else {
                    continue;
                };
                let id = VertexId(v);
                let load = way
                    && driver != v
                    && self.info[v as usize].kind == PinKind::CellIn
                    && self.clk.starts_at(id).is_empty()
                    && !self.clk.leads_to_data(id);
                if load {
                    out.push((v, net));
                    continue;
                }
                let what = || {
                    let net = self.src.names().net(self.graph.nets.name_id[net as usize]);
                    format!("instance `{}` is on net `{net}`,", name())
                };
                if let Some(e) = self.pre_pass_net(driver, &what) {
                    return Err(e);
                }
            }
        }
        Ok(out)
    }

    /// Whether the resize from cell `old` to `new` changes what the pins `way`
    /// ([`Timer::way_sinks`]) put on their nets: the capacitance of one differs at an edge in the
    /// corner in place, or its net is the data net of a start at a gate output and has wires,
    /// which the cone builds again.
    fn way_load_moves(&self, way: &[(u32, u32)], old: LibCellId, new: LibCellId) -> bool {
        let lib = &self.sv[self.cur].lib;
        way.iter().any(|&(v, net)| {
            let pin = self.info[v as usize].pin;
            let cap = |c| Rf::ALL.map(|rf| lib.pin_cap_ff(c, pin, rf).to_bits());
            let driver = VertexId(self.graph.nets.driver[net as usize]);
            cap(old) != cap(new) || (self.wire.is_some() && !self.clk.is_member(driver))
        })
    }

    /// The buffer overlay of a [`Move::Buffer`]: the load and wire model of the net with the
    /// buffer input in place of the sinks that move, and the [`Hop`] that computes the moved
    /// sinks. The seeds are the driver, the sinks that stay and the sinks that move.
    #[allow(
        clippy::too_many_lines,
        reason = "the checks of the move, then the overlay"
    )]
    fn prepare_buffer(
        &mut self,
        net: NetId,
        cell: LibCellId,
        sinks: &[PinId],
        at: Point,
        placed: &Placed<'_>,
        j: &mut Journal,
    ) -> Result<(BTreeSet<u32>, Hop), Diagnostic> {
        let bad = |m: String| Diagnostic::new(MOVE_UNUSABLE, m);
        let nl = self
            .src
            .as_netlist()
            .ok_or_else(|| invariant("a cone of a timer whose source is not a netlist"))?;
        let names = self.src.names();
        let g = &self.graph;
        let n = nl
            .flat_net_of(net)
            .ok_or_else(|| bad(format!("{net} is not a net of the timing graph")))?;
        let ni = n as usize;
        let net_name = names.net(g.nets.name_id[ni]);
        let driver = g.nets.driver[ni];
        if driver == NONE {
            return Err(bad(format!("net `{net_name}` has no driver")));
        }
        if let Some(e) = self.pre_pass_net(driver, &|| format!("net `{net_name}` is")) {
            return Err(e);
        }
        if self.clk.is_member(VertexId(driver)) {
            return Err(bad(format!("net `{net_name}` is on the clock network")));
        }
        if self.clk.in_ideal_net(VertexId(driver)) {
            return Err(bad(format!("net `{net_name}` is in an ideal network")));
        }
        if g.nets.tie[ni] {
            return Err(bad(format!("net `{net_name}` is a constant")));
        }
        // The cell: one input, one output and one positive unate combinational arc.
        let libs = nl
            .design()
            .libs
            .as_ref()
            .ok_or_else(|| invariant("a design with a netlist source has no library set"))?;
        if cell.raw() as usize >= self.sv[self.cur].lib.cells.len() {
            return Err(bad(format!("{cell} is not a library cell")));
        }
        let cell_name = &libs.master(cell).name;
        let arcs = self.sv[self.cur].lib.arcs_of(cell);
        let is_buffer = plain(libs, &self.sv[self.cur].lib, cell)
            && arcs.len() == 1
            && arcs[0].kind == LibArcKind::Combinational
            && arcs[0].sense == Sense::Positive;
        if !is_buffer {
            return Err(bad(format!(
                "cell `{cell_name}` is not a buffer: it needs one input, one output and one \
                 positive unate combinational arc"
            )));
        }
        let rec = arcs[0].clone();
        let pins = self.sv[self.cur].lib.pins_of(cell);
        let (in_thr, out_thr) = (
            pins[usize::from(rec.from_pin)].thresholds,
            pins[usize::from(rec.to_pin)].thresholds,
        );
        let in_cap =
            [Rf::Rise, Rf::Fall].map(|rf| self.sv[self.cur].lib.pin_cap_ff(cell, rec.from_pin, rf));
        // The sinks.
        let row = g.nets.sinks.row(ni);
        let mut moved_set: BTreeSet<u32> = BTreeSet::new();
        for &p in sinks {
            let pin_name = if p.raw() < nl.pin_base() {
                names.pin(SrcPin(p.raw()))
            } else {
                format!("{p}")
            };
            let v = g.vertex(SrcPin(p.raw())).filter(|v| row.contains(v));
            let Some(v) = v else {
                return Err(bad(format!(
                    "pin `{pin_name}` is not a sink of net `{net_name}`"
                )));
            };
            if self.info[v as usize].kind == PinKind::InOutPort {
                return Err(bad(format!(
                    "pin `{pin_name}` is bidirectional and cannot move behind a buffer"
                )));
            }
            moved_set.insert(v);
        }
        if moved_set.is_empty() {
            return Err(bad(format!(
                "no sink of net `{net_name}` moves behind the buffer"
            )));
        }
        let retained: Vec<u32> = row
            .iter()
            .copied()
            .filter(|v| !moved_set.contains(v))
            .collect();
        let moved: Vec<u32> = row
            .iter()
            .copied()
            .filter(|v| moved_set.contains(v))
            .collect();
        // Where the buffer input sits among the sinks in front of it: the order of the graph
        // that has the buffer, by level and then source pin. Its pin row is the next one, so it
        // follows every cell pin and precedes the ports.
        let buf_key = (g.vlevel[driver as usize] + 1, SrcPin(nl.pin_base()), false);
        let buf_ix = retained.partition_point(|&v| g.key(v) < buf_key);
        // The load of the net in front of the buffer and of the net behind it.
        let front_load = sinks_load(
            &self.sv[self.cur].lib,
            &self.res,
            &self.info,
            retained.iter().copied(),
            Some(in_cap),
        );
        let back_load = sinks_load(
            &self.sv[self.cur].lib,
            &self.res,
            &self.info,
            moved.iter().copied(),
            None,
        );
        // The models of the two nets, through the pin locations and the point of the buffer.
        let (mut front, mut back) = (None, None);
        if let Some(ctx) = self.wire_ctx.as_ref() {
            let lut = Lut::load()?;
            let w = self.wire_in(ctx, lut, *placed);
            let pin = |v: u32, cap: [f64; 2]| {
                let s = self.graph.vertex_src[v as usize];
                HypoPin {
                    at: self.src.location(s, placed),
                    id: s.0,
                    name: names.pin(s),
                    cap,
                }
            };
            // The pins of the buffer where a placed instance has them, with the IDs the next
            // two pin rows would have.
            let master = libs.master(cell);
            let buf = |pin: u16, id: u32, what: &str| HypoPin {
                at: NetlistSource::point_in(master, usize::from(pin), at, Orient::N),
                id,
                name: format!("the {what} of the buffer"),
                cap: [0.0; 2],
            };
            let mut s_front: Vec<HypoPin> =
                retained.iter().map(|&v| pin(v, sink_caps(&w, v))).collect();
            s_front.insert(
                buf_ix,
                HypoPin {
                    cap: in_cap,
                    ..buf(rec.from_pin, nl.pin_base(), "input")
                },
            );
            let s_back: Vec<HypoPin> = moved.iter().map(|&v| pin(v, sink_caps(&w, v))).collect();
            #[allow(clippy::cast_possible_truncation, reason = "a net index fits 32 bits")]
            let origin = ni as u32;
            front = Some(
                hypothetical_net_replacing(
                    &w,
                    origin,
                    &net_name,
                    &pin(driver, [0.0; 2]),
                    &s_front,
                )?
                .0,
            );
            back = Some(
                hypothetical_net_replacing(
                    &w,
                    origin,
                    &format!("{net_name} behind the buffer"),
                    &buf(rec.to_pin, nl.pin_base() + 1, "output"),
                    &s_back,
                )?
                .0,
            );
        }
        // Install the net in front of the buffer: its sinks keep their place in the sink
        // order, the moved ones have no delay (they are not computed from this model).
        j.loads.push((ni, self.sv[self.cur].loads[ni]));
        self.sv[self.cur].loads[ni] = front_load;
        if let (Some(model), None) = (self.wire.as_mut(), front.as_ref()) {
            // `timing.wire = none`: the buffer drops the stored network of the net.
            j.wire.push((ni, model.nets[ni].take()));
        }
        if let (Some(model), Some(f)) = (self.wire.as_mut(), front.as_ref()) {
            let mut elmore = [vec![f64::NAN; row.len()], vec![f64::NAN; row.len()]];
            let mut k = 0;
            for (i, v) in row.iter().enumerate() {
                if !moved_set.contains(v) {
                    // The buffer input sits at `buf_ix` among the sinks in front of it.
                    let at = k + usize::from(k >= buf_ix);
                    for rf in Rf::ALL {
                        elmore[rf.idx()][i] = f.elmore(rf)[at];
                    }
                    k += 1;
                }
            }
            j.wire.push((ni, model.nets[ni].clone()));
            model.nets[ni] = Some(Arc::new(NetWire::new(f.pi, elmore)));
        }
        let mut seeds: BTreeSet<u32> = BTreeSet::new();
        seeds.insert(driver);
        seeds.extend(row.iter().copied());
        let hop = Hop {
            driver,
            moved: moved.iter().enumerate().map(|(i, &v)| (v, i)).collect(),
            rec,
            in_thr,
            out_thr,
            front,
            buf_ix,
            back,
            back_load,
        };
        Ok((seeds, hop))
    }

    /// Computes the frontier from `seeds` level by level, like the forward propagation, until
    /// it is empty or `limit` vertices were computed, then reads the setup slack of the
    /// timed endpoints it reached (and of `ends`, whose check the move changed).
    #[allow(clippy::too_many_lines, reason = "the level loop, then the endpoints")]
    fn propagate(
        &mut self,
        touched: Touched,
        hop: Option<&Hop>,
        limit: u32,
        job: &Job,
        j: &mut Journal,
        stop: Option<&mut StopAt<'_>>,
    ) -> Result<Raw, Diagnostic> {
        // The buffers of the walk are the timer's, cleared and kept between calls; a panic
        // leaves them out of the timer, and the next call makes them again.
        let mut sc = std::mem::take(&mut self.cone_scratch);
        let out = self.propagate_in(&mut sc, touched, hop, (limit, job), j, stop);
        self.cone_scratch = sc;
        out
    }

    /// [`Timer::propagate`] with the buffers `sc`.
    fn propagate_in(
        &mut self,
        sc: &mut ConeScratch,
        (seeds, mut ends): Touched,
        hop: Option<&Hop>,
        (limit, job): (u32, &Job),
        j: &mut Journal,
        mut stop: Option<&mut StopAt<'_>>,
    ) -> Result<Raw, Diagnostic> {
        let mut told: BTreeSet<u32> = BTreeSet::new();
        // The frontier is a heap of `(key, vertex, full)`, so a level comes out in the order of
        // `Graph::key` and the entries of one vertex are next to each other. A vertex computes
        // in full when one of its entries is: the seeds (their loads, models or wire changed)
        // and every target of a vertex whose slew changed. Any other vertex of the cone has
        // only arrivals changed at its fan-in, as in the commit, and reads its stored delays.
        sc.frontier.clear();
        for v in seeds {
            if self.graph.is_live(v) {
                sc.frontier.push(Reverse((self.graph.key(v), v, true)));
            }
        }
        let limit = limit as usize;
        let mut done = 0_usize;
        let mut truncated = false;
        let mut held = false;
        #[cfg(test)]
        let mut levels = 0_usize;
        while let Some(&Reverse(((level, _, _), _, _))) = sc.frontier.peek() {
            #[cfg(test)]
            {
                assert!(
                    PANIC_AT_LEVEL.with(std::cell::Cell::get) != Some(levels),
                    "a forced panic in a cone"
                );
                levels += 1;
            }
            let room = limit - done;
            if room == 0 {
                truncated = true;
                break;
            }
            sc.take_level(level);
            if sc.batch.len() > room {
                sc.batch.truncate(room);
                truncated = true;
            }
            job.charge(sc.batch.len() as u64)?;
            done += sc.batch.len();
            sc.plain.clear();
            sc.reuse.clear();
            sc.moved.clear();
            for &(v, full) in &sc.batch {
                if hop.is_some_and(|h| h.moved.contains_key(&v)) {
                    sc.moved.push(v);
                } else {
                    sc.plain.push(v);
                    sc.reuse.push(!full);
                }
            }
            {
                let env = self.env();
                eval_reusing_into(
                    &env,
                    &self.sv[self.cur].vals,
                    &self.sv[self.cur].tags,
                    (&sc.plain, &sc.reuse),
                    &self.sv[self.cur].arc_delay,
                    Split {
                        grain: self.grain,
                        pool_from: pool_from(self.wire_ctx.is_some()),
                    },
                    &mut sc.outs,
                );
            }
            if let Some(h) = hop {
                for &m in &sc.moved {
                    sc.outs.push(self.buffer_out(h, m));
                }
            }
            // The results are placed in the order of the vertex IDs.
            sc.order.clear();
            sc.order
                .extend(sc.plain.iter().chain(&sc.moved).copied().zip(0..));
            sc.order.sort_unstable();
            for &(v, k) in &sc.order {
                // The slack of an endpoint before the cone writes its arrival, for the stop.
                let ei = self.ep_of[v as usize];
                let before = stop.as_ref().and_then(|_| self.slack_before(ei));
                let (changed, slew_changed) = self.cone_place(v, &sc.outs[k], j)?;
                if changed {
                    held |= self.push_targets(v, slew_changed, &mut sc.frontier);
                    if ei != NONE {
                        ends.insert(ei);
                    }
                    // No vertex of a later level changes an endpoint of this one, so its slack
                    // is final here.
                    if let (Some(old), Some(stop)) = (before, stop.as_deref_mut()) {
                        told.insert(ei);
                        if self.stops_at(ei, old, stop) {
                            return Ok(Raw::stopped(told));
                        }
                    }
                }
            }
            if truncated {
                break;
            }
        }
        let news = self.reached_slacks(ends);
        Ok(Raw {
            news,
            truncated: truncated || held,
            stopped: false,
            told,
        })
    }

    /// The setup slack by edge of endpoint `ei` as the timer has it, before a cone writes the
    /// arrival of its vertex; `None` for no endpoint and for one with no constraint.
    fn slack_before(&self, ei: u32) -> Option<[f64; 2]> {
        (ei != NONE && self.constrained[ei as usize])
            .then(|| self.setup_slack(ei as usize, Some(&self.sv[self.cur].init[ei as usize])))
    }

    /// Hands endpoint `ei`, whose arrival the cone just wrote, to `stop` with its slack `old`
    /// before and the change of it, when a bit of it changed. Whether the stop ends the cone.
    fn stops_at(&self, ei: u32, old: [f64; 2], stop: &mut StopAt<'_>) -> bool {
        let Some(new) = self.reached_slack(ei) else {
            return false;
        };
        let delta = [slack_delta(old[0], new[0]), slack_delta(old[1], new[1])];
        delta.iter().any(|d| d.to_bits() != 0)
            && stop(self.endpoints[ei as usize].vertex, old, delta)
    }

    /// The slack of the endpoints `ends` the cone reached, from their check rows as they would
    /// be.
    fn reached_slacks(&self, ends: BTreeSet<u32>) -> Vec<(u32, [f64; 2])> {
        ends.into_iter()
            .filter_map(|ei| self.reached_slack(ei).map(|s| (ei, s)))
            .collect()
    }

    /// The setup slack by edge of endpoint `ei` from its check rows as they would be; `None`
    /// for an endpoint with no constraint.
    fn reached_slack(&self, ei: u32) -> Option<[f64; 2]> {
        let e = ei as usize;
        if !self.constrained[e] {
            return None;
        }
        let mut row = {
            let ce = self.check_env_of(&self.sv[self.cur].tags, &self.sv[self.cur].vals);
            required_at(&ce, &self.endpoints[e])
        };
        if self.sv[self.cur].untimed.binary_search(&ei).is_ok() {
            row.clear();
        }
        Some(self.setup_slack(e, Some(&row)))
    }

    /// Puts the targets of vertex `v`, which changed a bit, on `frontier`, to compute in full
    /// when its slew changed. `true` when a target is not above `v`: it is behind a cut arc (a
    /// latch output), its departure is held, and the cone does not show the whole effect.
    fn push_targets(
        &self,
        v: u32,
        slew_changed: bool,
        frontier: &mut BinaryHeap<Reverse<FrontierEntry>>,
    ) -> bool {
        let mut held = false;
        for a in self.graph.fanout.row(v as usize) {
            let ai = a.0 as usize;
            if self.graph.arcs.disabled[ai] || matches!(self.graph.arcs.kind[ai], ArcKind::Check(_))
            {
                continue;
            }
            let t = self.graph.arcs.to[ai];
            if !self.graph.is_live(t) {
                continue;
            }
            if self.graph.vlevel[t as usize] > self.graph.vlevel[v as usize] {
                frontier.push(Reverse((self.graph.key(t), t, slew_changed)));
            } else {
                held = true;
            }
            // With the waveform model the sinks behind a cell arc read the slew at its input,
            // unless the arc is cut (`prop::fwd::InKind`).
            if slew_changed
                && self.wave
                && !self.graph.arcs.cut[ai]
                && matches!(self.graph.arcs.kind[ai], ArcKind::Cell(_))
            {
                for s in self.graph.net_sinks_of(t as usize) {
                    if self.graph.is_live(s)
                        && self.graph.vlevel[s as usize] > self.graph.vlevel[v as usize]
                    {
                        frontier.push(Reverse((self.graph.key(s), s, true)));
                    }
                }
            }
        }
        held
    }

    /// The arrivals, slew and arc delays of vertex `v` that the cone computed, written in
    /// place after the old ones are saved. Whether an arrival or slew changed bit for bit, and
    /// whether a slew did.
    fn cone_place(
        &mut self,
        v: u32,
        o: &VOut,
        j: &mut Journal,
    ) -> Result<(bool, bool), Diagnostic> {
        let vi = v as usize;
        let row = id_row(&self.sv[self.cur].tags, o);
        let slot_range = self.sv[self.cur].vals.slots(vi);
        let same = row.as_ref().is_some_and(|row| {
            row.len() == slot_range.len()
                && row
                    .iter()
                    .zip(slot_range.clone())
                    .all(|(r, s)| r.0 == self.sv[self.cur].vals.tag_slots[s])
        });
        let Some(row) = row.filter(|_| same) else {
            return Err(Diagnostic::new(
                MOVE_TAGS,
                format!(
                    "the move gives vertex `{}` other tags than it has",
                    self.name(VertexId(v))
                ),
            ));
        };
        let lo = self.sv[self.cur].vals.tag_lo[vi] as usize;
        j.verts.push(Saved {
            v: vi,
            lo,
            arrival: self.sv[self.cur].vals.arrival[lo * 4..(lo + row.len()) * 4].to_vec(),
            slew: std::array::from_fn(|k| self.sv[self.cur].vals.slew[vi * 4 + k]),
            arcs: o
                .arcs
                .iter()
                .map(|&(a, _)| (a as usize, self.sv[self.cur].arc_delay.get(a as usize)))
                .collect(),
        });
        let mut changed = false;
        let mut slew_changed = false;
        for (k, (_, arr)) in row.iter().enumerate() {
            for el in El::ALL {
                for rf in Rf::ALL {
                    let ix = Values::time_ix(lo + k, el, rf);
                    let x = arr[el.idx()][rf.idx()];
                    changed |= self.sv[self.cur].vals.arrival[ix].to_bits() != x.to_bits();
                    self.sv[self.cur].vals.arrival[ix] = x;
                }
            }
        }
        for el in El::ALL {
            for rf in Rf::ALL {
                let ix = Values::slew_ix(vi, el, rf);
                let x = o.slew[el.idx()][rf.idx()];
                let differs = self.sv[self.cur].vals.slew[ix].to_bits() != x.to_bits();
                changed |= differs;
                slew_changed |= differs;
                self.sv[self.cur].vals.slew[ix] = x;
            }
        }
        for &(a, d) in &o.arcs {
            self.sv[self.cur].arc_delay.set(a as usize, d);
        }
        Ok((changed, slew_changed))
    }

    /// The arrivals and slew of sink `m` of a net, which moves behind the buffer of `hop`:
    /// the net in front of the buffer, the buffer arc and the net behind it, in the order of
    /// the additions in a graph that has the buffer.
    fn buffer_out(&self, hop: &Hop, m: u32) -> VOut {
        let env = self.env();
        let (vals, tags) = (&self.sv[self.cur].vals, &self.sv[self.cur].tags);
        let (d, mi) = (hop.driver as usize, m as usize);
        let ix = hop.moved[&m];
        let mut out = VOut::new();
        let nan = [[f64::NAN; 2]; 2];
        let (mut t1, mut rd, mut t2) = (nan, nan, nan);
        for el in El::ALL {
            for rf in Rf::ALL {
                let s_in = vals.slew[Values::slew_ix(d, el, rf)];
                if !s_in.is_finite() {
                    continue;
                }
                let (a, s1, _) = sink_hop_with(
                    true,
                    hop.front.as_ref(),
                    hop.buf_ix,
                    (env.thresholds(d), Some(&hop.in_thr)),
                    rf,
                    s_in,
                    (
                        |c| drive_resistance(&env, d, el, rf, s_in, c),
                        env.wave.then_some(|pi: Pi| {
                            drive_shape(&env, d, el, rf, pi, &timer_slews(&env, vals))
                        }),
                    ),
                );
                // The buffer is positive unate: the edge is the same behind it.
                for &out_rf in out_edges(hop.rec.sense, rf) {
                    let (pi, load) = match &hop.back {
                        Some(w) => (Some(w.pi[out_rf.idx()]), w.pi[out_rf.idx()].total()),
                        None => (
                            None,
                            hop.back_load.pin[out_rf.idx()] + hop.back_load.port[el.idx()],
                        ),
                    };
                    let (r, _) = cell_hop(&env, &hop.rec, Some(&hop.out_thr), pi, load, s1, out_rf);
                    let Some(r) = r else { continue };
                    // The buffer drives the net behind it with its one arc: the resistance the
                    // committed graph finds over the arcs into the buffer output.
                    let back_rd = |c| {
                        let x = arc_resistance(
                            env.lib,
                            &hop.rec,
                            &hop.out_thr,
                            out_rf,
                            r.slew,
                            c,
                            env.calc,
                        );
                        x.filter(|x| x.is_finite() && *x > 0.0)
                            .ok_or(Fallback::DriveRes)
                    };
                    // The same arc drives the sinks behind it with its waveform at its input slew.
                    let back_shape = |pi: Pi| {
                        arc_shape(env.lib, &hop.rec, &hop.out_thr, out_rf, s1, pi)
                            .map(|(_, s)| s)
                            .ok_or(Fallback::WaveShape)
                    };
                    let (b, s2, _) = sink_hop_with(
                        true,
                        hop.back.as_ref(),
                        ix,
                        (Some(&hop.out_thr), env.thresholds(mi)),
                        out_rf,
                        r.slew,
                        (back_rd, env.wave.then_some(back_shape)),
                    );
                    t1[el.idx()][out_rf.idx()] = a;
                    rd[el.idx()][out_rf.idx()] = r.delay;
                    t2[el.idx()][out_rf.idx()] = b;
                    merge_into(el, &mut out.slew[el.idx()][out_rf.idx()], s2);
                }
            }
        }
        for slot in slots(vals, d) {
            let Some(tag) = tags.get(vals.tag_slots[slot]) else {
                continue;
            };
            let mut arr: Arr = NAN_ARR;
            for el in El::ALL {
                for rf in Rf::ALL {
                    let x = vals.arrival[Values::time_ix(slot, el, rf)];
                    let (a, r, b) = (
                        t1[el.idx()][rf.idx()],
                        rd[el.idx()][rf.idx()],
                        t2[el.idx()][rf.idx()],
                    );
                    if x.is_finite() && a.is_finite() && r.is_finite() && b.is_finite() {
                        arr[el.idx()][rf.idx()] = ((x + a) + r) + b;
                    }
                }
            }
            out.tags.push((tag, arr));
        }
        exc::settle(&env, tags, &mut out, m);
        out
    }

    /// The worst setup slack by edge of endpoint `e` with the check rows `init` (the rows the
    /// full pass starts the required times from), from the arrivals as they are and the
    /// required times behind the endpoint as they are. `INFINITY` for an edge with none.
    pub(crate) fn setup_slack(&self, e: usize, init: Option<&[(usize, Arr)]>) -> [f64; 2] {
        let v = self.endpoints[e].vertex;
        let cells = self.required_from(v.0 as usize, init);
        let mut best = [f64::INFINITY; 2];
        for (k, slot) in self.sv[self.cur].vals.slots(v.0 as usize).enumerate() {
            for rf in Rf::ALL {
                let a = self.sv[self.cur].vals.arrival[Values::time_ix(slot, El::Late, rf)];
                let r = cells[k][El::Late.idx() * 2 + rf.idx()];
                if a.is_finite() && r.is_finite() {
                    best[rf.idx()] = best[rf.idx()].min(r - a);
                }
            }
        }
        best
    }

    /// Puts back what a cone wrote and what its patch changed, newest first.
    fn restore(&mut self, j: Journal, para: &mut Estimator) {
        for s in j.verts.into_iter().rev() {
            self.sv[self.cur].vals.arrival[s.lo * 4..s.lo * 4 + s.arrival.len()]
                .copy_from_slice(&s.arrival);
            self.sv[self.cur].vals.slew[s.v * 4..s.v * 4 + 4].copy_from_slice(&s.slew);
            for (a, d) in s.arcs.into_iter().rev() {
                self.sv[self.cur].arc_delay.set(a, d);
            }
        }
        for (inst, old) in j.masters.into_iter().rev() {
            para.swap_master(inst, old);
        }
        for (m, old) in j.models.into_iter().rev() {
            self.graph.models[m] = old;
        }
        for (v, old) in j.info.into_iter().rev() {
            self.info[v] = old;
        }
        for (n, old) in j.loads.into_iter().rev() {
            self.sv[self.cur].loads[n] = old;
        }
        for (n, old) in j.buf_slots.into_iter().rev() {
            self.bufnets.set_slot(n, old);
        }
        if let Some(m) = j.bufnets {
            self.bufnets.rollback(m);
        }
        if let Some(model) = self.wire.as_mut() {
            for (n, old) in j.wire.into_iter().rev() {
                model.nets[n] = old;
            }
            if let Some(f) = j.fallbacks {
                model.fallbacks = f;
            }
        }
    }

    /// Notes which of the moves evaluated since the last sync the changes `dirty` commit,
    /// before the sync patches anything: when it is exactly one move, the change set touches
    /// nothing but the objects of that move, and the values of a scenario are up to date,
    /// the endpoints its cone reached in that scenario are kept for the comparison at the end
    /// of the next update, one comparison per scenario the move was evaluated in. The
    /// evaluated moves are then forgotten. Costs one pass over the evaluated moves.
    pub(crate) fn take_cone_check(
        &mut self,
        snap: &craft_db::Snapshot,
        dirty: Option<&craft_db::Dirty>,
    ) -> Vec<(usize, ConeCheck)> {
        let evaluated = std::mem::take(&mut self.last_eval);
        let Some(dirty) = dirty else {
            return Vec::new();
        };
        let mut matched = evaluated
            .iter()
            .filter(|((_, mv), _)| committed(mv, &snap.design, dirty))
            .peekable();
        let Some(((_, first), _)) = matched.peek() else {
            return Vec::new();
        };
        let first = first.clone();
        let mut out = Vec::new();
        for ((s, mv), e) in matched {
            if *mv != first {
                // More than one move commits: no comparison is made.
                return Vec::new();
            }
            let up_to_date = self.failed.is_none()
                && !self.sv[*s].stale
                && self.sv[*s].pending == crate::incr::Pending::default();
            if up_to_date {
                out.push((
                    *s,
                    ConeCheck {
                        reached: e.reached.clone(),
                        truncated: e.truncated,
                        clock_held: e.clock_held,
                    },
                ));
            }
        }
        out
    }

    /// Compares the committed change of the setup slack of the endpoints the cone reached
    /// with the evaluated one, once the update after the commit has ended. Charges `job` one
    /// unit per endpoint; when that fails the comparison stays for the next update.
    ///
    /// # Errors
    /// `KRN0002` or `KRN0003` from the job.
    pub(crate) fn settle_cone_check(&mut self, job: &Job) -> Result<(), Diagnostic> {
        let Some(n) = self.sv[self.cur]
            .cone_check
            .as_ref()
            .map(|c| c.reached.len())
        else {
            return Ok(());
        };
        job.charge(n as u64)?;
        let Some(check) = self.sv[self.cur].cone_check.take() else {
            return Ok(());
        };
        let mut disagreed = false;
        for r in &check.reached {
            let src = if r.port {
                self.src
                    .as_netlist()
                    .map_or(u32::MAX, NetlistSource::pin_base)
                    .saturating_add(r.pin)
            } else {
                r.pin
            };
            let Some(v) = self.graph.vertex(SrcPin(src)) else {
                disagreed = true;
                continue;
            };
            let e = self.ep_of[v as usize];
            if e == NONE || !self.constrained[e as usize] {
                disagreed = true;
                continue;
            }
            let new = self.setup_slack(e as usize, Some(&self.sv[self.cur].init[e as usize]));
            let got = bits2([slack_delta(r.old[0], new[0]), slack_delta(r.old[1], new[1])]);
            disagreed |= got != r.pred;
        }
        self.cone_stats.evaluated += 1;
        self.cone_stats.disagreed += u64::from(disagreed && !check.clock_held);
        self.cone_stats.truncated += u64::from(check.truncated);
        self.cone_stats.clock_held += u64::from(check.clock_held);
        Ok(())
    }
}

/// Whether the design already has the cell `mv` gives an instance: nothing will commit it.
fn holds(mv: &Move, design: &craft_db::Design) -> bool {
    match mv {
        Move::Resize { inst, to } => {
            inst.raw() < design.insts.len()
                && design.insts.is_alive(*inst)
                && *design.insts.master.get(inst.raw()) == MasterRef::LibCell(*to)
        }
        Move::Buffer { .. } | Move::SwapCandidate { .. } => false,
    }
}

/// Whether the changes `dirty`, which lead to `design`, are the commit of `mv` and nothing
/// else: for a resize, the one instance has the new cell and is the only record changed; for
/// a buffer, a new instance of the cell drives the net the sinks moved to, and the records
/// changed are that instance, the owners of the sinks, the net and the new net.
fn committed(mv: &Move, design: &craft_db::Design, dirty: &craft_db::Dirty) -> bool {
    let quiet = dirty.dp_regions.is_empty()
        && dirty.extensions.is_empty()
        && !dirty.all_placement
        && !dirty.floorplan
        && !dirty.constraints;
    if !quiet {
        return false;
    }
    match mv {
        Move::Resize { inst, .. } => {
            holds(mv, design) && dirty.insts == [*inst] && dirty.nets.is_empty()
        }
        Move::Buffer {
            net,
            cell,
            sinks,
            at,
        } => {
            let live = |p: &PinId| p.raw() < design.pins.len() && design.pins.is_alive(*p);
            if !sinks.iter().all(live) {
                return false;
            }
            let nets: BTreeSet<_> = sinks
                .iter()
                .map(|p| *design.pins.net.get(p.raw()))
                .collect();
            let (Some(Some(behind)), 1) = (nets.first().copied(), nets.len()) else {
                return false;
            };
            let owners: BTreeSet<InstId> = sinks
                .iter()
                .map(|p| *design.pins.inst.get(p.raw()))
                .collect();
            // The one instance that is not the owner of a sink is the buffer.
            let others: Vec<InstId> = dirty
                .insts
                .iter()
                .copied()
                .filter(|i| !owners.contains(i))
                .collect();
            let [buf] = others[..] else {
                return false;
            };
            behind != *net
                && owners.iter().all(|o| dirty.insts.contains(o))
                && buf.raw() < design.insts.len()
                && design.insts.is_alive(buf)
                && *design.insts.master.get(buf.raw()) == MasterRef::LibCell(*cell)
                && (
                    *design.insts.x.get(buf.raw()),
                    *design.insts.y.get(buf.raw()),
                ) == (at.x, at.y)
                && *design.insts.orient.get(buf.raw()) == Orient::N
                && design
                    .pins_of(buf)
                    .iter()
                    .any(|p| *design.pins.net.get(p.raw()) == Some(behind))
                && dirty.nets.iter().all(|n| n == net || *n == behind)
                && dirty.nets.contains(&behind)
        }
        Move::SwapCandidate { .. } => false,
    }
}
