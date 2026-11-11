//! The timer of a served checkpoint: one timer per content id, built once from the snapshot with
//! the defaults of the timing knobs, and the summary and path windows read from it.
//!
//! [`build`] runs one full update and keeps the timer behind a mutex with the summary of both
//! checks. [`TimerModel::paths`] walks the worst paths for a request. Nothing here reads a clock
//! or starts a thread: the server owns the state machine around it (`sc-server::timing`). A
//! build is cancelled through its [`Job`]. The build uses the rayon pool, so it must not be
//! called from a pool thread that something waits on.
//!
//! Wire model: `timing.wire = steiner` when every instance is placed (the model needs a place for
//! every pin, a partly placed design would be `TIM0401`), `none` otherwise (the checkpoint
//! records no timing knobs and the timer has no routed parasitics), the other knobs at their
//! defaults. The model is in the summary and the state.
//!
//! Cost of a path request: the timer's own walk of the paths it visits, one `Path` alive at a
//! time (`critical_paths_each` with a sink that keeps only rows or the one asked path), so the
//! memory is the answer plus one path. Without `through` the visited paths are the first
//! `skip + take` of the order (after a sort of the candidates of all timed endpoints, which
//! follows the endpoints); with `from` up to `scan` of them. With `through` the timer builds
//! every path through that pin before it gives the first (the cone of the pin). Path walks are
//! serial behind one mutex: a request that finds it taken is refused as busy, never queued.

use std::sync::{Mutex, MutexGuard, PoisonError};

use sc_api::diag::Diagnostic;
use sc_api::knob::{KnobValues, Knobs};
use sc_core::id::{PinId, PortId};
use sc_db::{Design, PlaceStatus, Snapshot};
use sc_kernel::Job;
use sc_timing::checks::EndKind;
use sc_timing::checks::flop::CheckLabel;
use sc_timing::codes::{INVARIANT, NO_LIBRARY, QUERY_NO_CLOCK, QUERY_NO_PIN};
use sc_timing::cons::UNCLOCKED;
pub use sc_timing::path::Check;
use sc_timing::path::{PathClass, PathGroup, PointKind, StartKind};
use sc_timing::{
    ClockId, HfnKnobs, Path, PathFilter, Rf, Scenario, Timer, TimingKnobs, VertexId, WireKnobs,
};
use serde::Serialize;

use crate::codes::SERVED_TIMING_NO_CLOCK;
use crate::inspect::NetIndex;

const SC: Scenario = Scenario(0);

/// Most bins of a slack histogram.
pub const MAX_BINS: usize = 64;

/// Why there is no timer.
#[derive(Debug)]
pub enum BuildError {
    /// The design cannot be timed: no library set (`TIM0108`) or no constraints (`TIM0501`).
    Unavailable(Diagnostic),
    /// The build or the update failed.
    Failed(Diagnostic),
    /// The job was cancelled.
    Cancelled,
}

/// WNS, TNS and failing endpoints of one check.
#[derive(Debug, Clone, Serialize)]
pub struct Figures {
    /// The worst slack in ps; `null` when no endpoint is timed for this clock and check.
    pub wns: Option<f64>,
    /// The sum of the negative slacks in ps.
    pub tns: f64,
    /// The number of endpoints with a negative slack.
    pub failing: u32,
}

/// One row of the summary: a capture clock.
#[derive(Debug, Clone, Serialize)]
pub struct ClockRow {
    /// The clock name, or `(unclocked)` for the checks with no capture clock.
    pub name: String,
    /// The period in ps; `null` for a clock without one (unclocked, or generated and not made).
    pub period: Option<f64>,
    /// The setup figures.
    pub setup: Figures,
    /// The hold figures.
    pub hold: Figures,
}

/// A slack histogram of the timed endpoints of one check. Bin `i` is the slacks from
/// `first + i * width` up to but not including `first + (i + 1) * width`; a slack on an edge is
/// in the bin that starts there. The width is the smallest of 1, 2 and 5 times a power of ten
/// in ps for which the bins from the one of the worst slack to the one of the best slack are at
/// most [`MAX_BINS`]; `first` is a multiple of the width, so 0 is always an edge and no bin
/// holds both failing and passing endpoints. Every timed endpoint counts once, with its worst
/// slack across clocks and edges.
#[derive(Debug, Clone, Serialize)]
pub struct Histogram {
    /// The width of a bin in ps.
    pub width: f64,
    /// The lower edge of the first bin in ps.
    pub first: f64,
    /// The count of each bin; empty when no endpoint is timed.
    pub counts: Vec<u64>,
}

/// The figures of one check over the whole design.
#[derive(Debug, Clone, Serialize)]
pub struct CheckSummary {
    /// `setup` or `hold`.
    pub check: &'static str,
    /// The endpoints with a slack for this check.
    pub timed: u64,
    /// The whole design: every timed endpoint once, with its worst slack.
    pub total: Figures,
    /// The histogram of the timed endpoints.
    pub histogram: Histogram,
}

/// The summary of the timer.
#[derive(Debug, Clone, Serialize)]
pub struct Summary {
    /// The wire model of the timer: `steiner` or `none`.
    pub wire_model: &'static str,
    /// The corner of the library set the timer was built with.
    pub corner: String,
    /// The endpoints of the design, timed or not.
    pub endpoints: u64,
    /// One row per capture clock, in clock order, the unclocked row last.
    pub clocks: Vec<ClockRow>,
    /// Setup, then hold.
    pub checks: Vec<CheckSummary>,
}

/// A built timer with its summary.
pub struct TimerModel {
    /// The timer, or `None` while a [`TimerLease`] holds it.
    timer: Mutex<Option<Timer>>,
    summary: Summary,
}

/// The timer of a model, taken out of it for the life of the lease and put back when the lease
/// is dropped (also on a panic). One lease at a time: a second `lease` finds the timer taken.
/// `R` is `&TimerModel` or `Arc<TimerModel>`; the lease of an `Arc` can be held while the
/// caller uses other things.
pub struct TimerLease<R: std::ops::Deref<Target = TimerModel>> {
    model: R,
    timer: Option<Timer>,
}

impl<R: std::ops::Deref<Target = TimerModel>> std::ops::Deref for TimerLease<R> {
    type Target = Timer;
    fn deref(&self) -> &Timer {
        self.timer
            .as_ref()
            .unwrap_or_else(|| unreachable!("a lease holds its timer"))
    }
}

impl<R: std::ops::Deref<Target = TimerModel>> std::ops::DerefMut for TimerLease<R> {
    fn deref_mut(&mut self) -> &mut Timer {
        self.timer
            .as_mut()
            .unwrap_or_else(|| unreachable!("a lease holds its timer"))
    }
}

impl<R: std::ops::Deref<Target = TimerModel>> Drop for TimerLease<R> {
    fn drop(&mut self) {
        *lock(&self.model.timer) = self.timer.take();
    }
}

fn all_placed(d: &Design) -> bool {
    let mut any = false;
    for i in 0..d.insts.len() {
        if !*d.insts.alive.get(i) {
            continue;
        }
        if *d.insts.status.get(i) == PlaceStatus::Unplaced {
            return false;
        }
        any = true;
    }
    any
}

fn z(x: f64) -> f64 {
    x + 0.0
}

fn finite(x: f64) -> Option<f64> {
    x.is_finite().then(|| z(x))
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

fn default_knobs(wire: &str) -> KnobValues {
    let mut v = KnobValues::new();
    for d in TimingKnobs::defs()
        .into_iter()
        .chain(WireKnobs::defs())
        .chain(HfnKnobs::defs())
    {
        v.insert(d.name, d.default);
    }
    v.insert(
        "timing.wire".to_owned(),
        sc_api::knob::KnobValue::Str(wire.to_owned()),
    );
    v
}

fn classify(job: &Job, d: Diagnostic) -> BuildError {
    if job.is_cancelled() {
        BuildError::Cancelled
    } else if *d.code() == NO_LIBRARY {
        BuildError::Unavailable(d)
    } else {
        BuildError::Failed(d)
    }
}

/// Builds the timer of `snap` and runs one full update. `step` is told the name of each phase
/// before it starts. The knobs are their defaults.
///
/// # Errors
/// [`BuildError::Unavailable`] without a library set or without constraints (no clock gives
/// no endpoint a capture clock), [`BuildError::Cancelled`] after `job.cancel()`, else
/// [`BuildError::Failed`] with the diagnostic of the timer.
pub fn build(snap: &Snapshot, job: &Job, step: &dyn Fn(&str)) -> Result<TimerModel, BuildError> {
    if snap.design.libs.is_none() {
        return Err(BuildError::Unavailable(Diagnostic::new(
            NO_LIBRARY,
            "the checkpoint has no library set, so the timer has no timing data",
        )));
    }
    if snap.design.constraints.cmds.is_empty() {
        return Err(BuildError::Unavailable(Diagnostic::new(
            SERVED_TIMING_NO_CLOCK,
            "the checkpoint has no timing constraints, so the design cannot be timed",
        )));
    }
    let wire_model = if all_placed(&snap.design) {
        "steiner"
    } else {
        "none"
    };
    let values = default_knobs(wire_model);
    let knobs = TimingKnobs::from_values(&values).map_err(BuildError::Failed)?;
    let wire = WireKnobs::from_values(&values).map_err(BuildError::Failed)?;
    step("Building the timing graph");
    let (mut t, _notes) =
        Timer::new_buffered(snap, &knobs, &wire, None, job).map_err(|d| classify(job, d))?;
    if t.resolved().clocks.is_empty() {
        return Err(BuildError::Unavailable(Diagnostic::new(
            SERVED_TIMING_NO_CLOCK,
            "the constraints define no clock, so the design cannot be timed",
        )));
    }
    step("Propagating arrivals");
    t.update_full(job).map_err(|d| classify(job, d))?;
    step("Summarising endpoints");
    let corner = snap
        .design
        .libs
        .as_ref()
        .map_or_else(String::new, |l| l.corner.clone());
    let summary = summarise(&mut t, wire_model, corner).map_err(|d| classify(job, d))?;
    Ok(TimerModel {
        timer: Mutex::new(Some(t)),
        summary,
    })
}

fn figures(wns: f64, tns: f64, failing: u32) -> Figures {
    Figures {
        wns: finite(wns),
        tns: z(tns),
        failing,
    }
}

/// The histogram of `slacks` by the rule of [`Histogram`].
#[must_use]
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_precision_loss,
    reason = "bin indices are small non-negative whole numbers"
)]
pub fn histogram(slacks: &[f64]) -> Histogram {
    let (lo, hi) = slacks
        .iter()
        .fold((f64::INFINITY, f64::NEG_INFINITY), |(a, b), &s| {
            (a.min(s), b.max(s))
        });
    if !lo.is_finite() {
        return Histogram {
            width: 1.0,
            first: 0.0,
            counts: Vec::new(),
        };
    }
    let mut width = 1.0;
    'found: for k in -3..=15 {
        for m in [1.0, 2.0, 5.0] {
            let w = m * 10f64.powi(k);
            let n = ((hi / w).floor() - (lo / w).floor()) + 1.0;
            if n <= MAX_BINS as f64 {
                width = w;
                break 'found;
            }
        }
    }
    let first_ix = (lo / width).floor();
    let bins = ((hi / width).floor() - first_ix) as usize + 1;
    let mut counts = vec![0_u64; bins];
    for &s in slacks {
        let ix = (((s / width).floor() - first_ix) as usize).min(bins - 1);
        counts[ix] += 1;
    }
    Histogram {
        width,
        first: z(first_ix * width),
        counts,
    }
}

fn blank_row(name: String, period: Option<f64>) -> ClockRow {
    let empty = Figures {
        wns: None,
        tns: 0.0,
        failing: 0,
    };
    ClockRow {
        name,
        period,
        setup: empty.clone(),
        hold: empty,
    }
}

fn summarise(
    t: &mut Timer,
    wire_model: &'static str,
    corner: String,
) -> Result<Summary, Diagnostic> {
    let rows = t.summary(SC)?;
    let mut clocks: Vec<ClockRow> = t
        .resolved()
        .clocks
        .iter()
        .map(|c| blank_row(c.name.clone(), finite(c.period)))
        .collect();
    let mut unclocked: Option<ClockRow> = None;
    for r in rows.iter().filter(|r| r.class == PathClass::All) {
        let slot = match r.group {
            PathGroup::Total => continue,
            PathGroup::Clock(ClockId(i)) => match clocks.get_mut(i as usize) {
                Some(c) => c,
                None => continue,
            },
            PathGroup::Unclocked => unclocked
                .get_or_insert_with(|| blank_row(sc_timing::path::UNCLOCKED_NAME.to_owned(), None)),
        };
        let f = figures(r.wns, r.tns, r.violators);
        match r.check {
            Check::Setup => slot.setup = f,
            Check::Hold => slot.hold = f,
        }
    }
    clocks.extend(unclocked);
    let mut checks = Vec::new();
    for check in [Check::Setup, Check::Hold] {
        let slacks: Vec<f64> = t
            .endpoint_slacks(SC, check.el())?
            .into_iter()
            .map(|(_, s)| s)
            .collect();
        let total = rows
            .iter()
            .find(|r| r.check == check && r.group == PathGroup::Total)
            .map_or_else(
                || figures(f64::NAN, 0.0, 0),
                |r| figures(r.wns, r.tns, r.violators),
            );
        checks.push(CheckSummary {
            check: check.name(),
            timed: slacks.len() as u64,
            total,
            histogram: histogram(&slacks),
        });
    }
    Ok(Summary {
        wire_model,
        corner,
        endpoints: t.endpoints().len() as u64,
        clocks,
        checks,
    })
}

/// One point of a path.
#[derive(Debug, Serialize)]
pub struct PointOut {
    /// `pin` or `net`.
    pub kind: &'static str,
    /// The flat name of the pin, or the name of the net.
    pub pin: String,
    /// The instance of a cell pin; `null` for a port and a net.
    pub cell: Option<String>,
    /// The library cell of a cell pin.
    pub master: Option<String>,
    /// The sinks of the net the pin drives.
    pub fanout: Option<u32>,
    /// The load on the net in fF.
    pub cap: Option<f64>,
    /// The slew in ps.
    pub slew: Option<f64>,
    /// The delay added at the point in ps.
    pub incr: f64,
    /// The arrival time in ps.
    pub arrival: f64,
    /// `rise` or `fall`.
    pub edge: &'static str,
    /// The x of the pin in DBU; `null` for a net, an unplaced pin or a pin with no shape.
    pub x: Option<i32>,
    /// The y of the pin in DBU.
    pub y: Option<i32>,
    /// The box `[x0, y0, x1, y1]` in DBU of the placed instance of a cell pin, from its origin,
    /// orientation and the size of its master; `null` for a port, a net, an unplaced instance
    /// and a module instance.
    pub rect: Option<[i32; 4]>,
}

/// The launch side of a path.
#[derive(Debug, Serialize)]
pub struct LaunchOut {
    /// The launch clock; `null` without one.
    pub clock: Option<String>,
    /// The edge at the clock source.
    pub edge: &'static str,
    /// `input_port`, `register`, `clock_data` or `latch_borrow`.
    pub kind: &'static str,
    /// The instance of a register, or the port.
    pub name: String,
    /// The library cell of a register.
    pub cell: Option<String>,
    /// The time of the launch edge in ps.
    pub edge_time: f64,
    /// The clock network delay up to the start in ps.
    pub latency: f64,
    /// `true` when the latency is the propagated delay of the clock.
    pub propagated: bool,
    /// The input delay of an input port in ps.
    pub ext_delay: Option<f64>,
    /// The time a latch borrowed in ps.
    pub borrow: Option<f64>,
}

/// The capture side of a path: the rows of the capture clock section and of the result.
#[derive(Debug, Serialize)]
pub struct CaptureOut {
    /// The capture clock; `null` without one.
    pub clock: Option<String>,
    /// The capture edge at the clock source.
    pub edge: &'static str,
    /// `flop`, `output_port`, `latch` or `clock_gate`.
    pub kind: &'static str,
    /// The instance of a register, or the port.
    pub name: String,
    /// The library cell of a register.
    pub cell: Option<String>,
    /// The time of the capture edge in ps, without latency.
    pub edge_time: f64,
    /// The clock network delay at the capture pin in ps.
    pub latency: f64,
    /// `true` when the latency is the propagated delay of the clock.
    pub propagated: bool,
    /// The clock reconvergence pessimism in ps. Always `null`: the timer does not remove it.
    pub reconvergence_pessimism: Option<f64>,
    /// What the clock uncertainty adds to the required time in ps (negative for setup).
    pub uncertainty: f64,
    /// `lib_setup`, `lib_hold`, `output_delay`, `time_borrowed` or `max_delay`.
    pub check: &'static str,
    /// What the check adds to the required time in ps: the setup time and the output delay
    /// subtract, the hold time adds.
    pub check_delta: f64,
}

/// A path.
#[derive(Debug, Serialize)]
pub struct PathOut {
    /// The place of the path in the answer for these filters, from 0: the `n` of `path/{n}`.
    pub id: usize,
    /// `setup` or `hold`.
    pub check: &'static str,
    /// The first pin of the path (the clock pin of a register, or the port).
    pub startpoint: String,
    /// The endpoint pin.
    pub endpoint: String,
    /// The launch clock; `null` without one.
    pub launch_clock: Option<String>,
    /// The capture clock; `null` without one.
    pub capture_clock: Option<String>,
    /// The edge of the data at the endpoint.
    pub edge: &'static str,
    /// The slack in ps.
    pub slack: f64,
    /// The arrival time at the endpoint in ps.
    pub arrival: f64,
    /// The required time at the endpoint in ps.
    pub required: f64,
    /// The number of nets the data crosses from the startpoint to the endpoint: the driver
    /// pins on the path.
    pub depth: u32,
    /// The data path delay in ps: the arrival at the endpoint less the arrival of the launch
    /// clock at the startpoint.
    pub delay: f64,
    /// The launch side.
    pub launch: LaunchOut,
    /// The capture side; `null` when the endpoint has no check of its own (`TIM0705`).
    pub capture: Option<CaptureOut>,
    /// The points from the startpoint to the endpoint.
    pub points: Vec<PointOut>,
    /// The abstract estimated cell views the path passes through.
    pub estimated_macros: Vec<String>,
}

/// What a path window asks for. Names are flat names of pins and ports, exact.
#[derive(Debug, Clone)]
pub struct PathQuery {
    /// Setup or hold.
    pub check: Check,
    /// The most paths to return.
    pub count: usize,
    /// Only paths that start at this instance, port or clock pin: found among the worst
    /// `scan` paths that the other filters keep.
    pub from: Option<String>,
    /// Only paths through this pin or port.
    pub through: Option<String>,
    /// Only paths to this endpoint pin or port.
    pub to: Option<String>,
    /// Only paths captured by this clock.
    pub clock: Option<String>,
    /// The paths walked to find those that match `from`.
    pub scan: usize,
    /// The paths of the order before the first row: the offset of a page.
    pub skip: usize,
    /// Only paths with a slack of at least this many ps.
    pub slack_min: Option<f64>,
    /// Only paths with a slack below this many ps. The order is by slack, so the walk ends at
    /// the first path that is not below it.
    pub slack_max: Option<f64>,
    /// The most paths a request walks for `slack_min` (the paths before the range are walked,
    /// not kept).
    pub walk: usize,
}

/// One row of the path table: a path without its points.
#[derive(Debug, Serialize)]
pub struct PathRow {
    /// The place in the answer for these filters, from 0: the `n` of `path/{n}`.
    pub id: usize,
    /// The first pin of the path.
    pub startpoint: String,
    /// The endpoint pin.
    pub endpoint: String,
    /// The launch clock; `null` without one.
    pub launch_clock: Option<String>,
    /// The capture clock; `null` without one.
    pub capture_clock: Option<String>,
    /// The edge of the data at the endpoint.
    pub edge: &'static str,
    /// The slack in ps.
    pub slack: f64,
    /// The number of nets on the path.
    pub depth: u32,
    /// The data path delay in ps.
    pub delay: f64,
}

/// The answer to a path window: rows, worst first.
#[derive(Debug, Serialize)]
pub struct PathsOut {
    /// `setup` or `hold`.
    pub check: &'static str,
    /// The rows.
    pub paths: Vec<PathRow>,
    /// With `from` or a slack range: the number of paths walked.
    pub scanned: Option<usize>,
    /// `true` when `from` or a slack range was given and the scan limit was reached, so a
    /// matching path may be missing.
    pub truncated: bool,
}

/// A request that cannot be answered.
#[derive(Debug)]
pub enum QueryError {
    /// A name is not a pin, a port or a clock (`TIM0702`, `TIM0703`).
    Name(Diagnostic),
    /// The timer failed.
    Timer(Diagnostic),
    /// Another request is walking paths; ask again.
    Busy,
}

impl From<Diagnostic> for QueryError {
    fn from(d: Diagnostic) -> Self {
        QueryError::Timer(d)
    }
}

fn edge(rf: Rf) -> &'static str {
    match rf {
        Rf::Rise => "rise",
        Rf::Fall => "fall",
    }
}

fn instance_of(pin: &str) -> Option<String> {
    pin.rsplit_once('/').map(|(i, _)| i.to_owned())
}

fn place(t: &Timer, design: &Design, index: &NetIndex, v: VertexId) -> (Option<i32>, Option<i32>) {
    let Some(src) = t.graph().vertex_src.get(v.0 as usize) else {
        return (None, None);
    };
    let pins = design.pins.len();
    let found = if src.0 < pins {
        design.pin_point(PinId::new(src.0))
    } else {
        let port = src.0 - pins;
        design.port_point_in(PortId::new(port), index.io_pins_of(port))
    };
    found.map_or((None, None), |p| (Some(p.x), Some(p.y)))
}

/// The box of the placed instance that owns the pin of vertex `v`.
fn cell_box(t: &Timer, design: &Design, v: VertexId) -> Option<[i32; 4]> {
    let src = t.graph().vertex_src.get(v.0 as usize)?;
    if src.0 >= design.pins.len() {
        return None;
    }
    let inst = design.pins.inst.get(src.0).raw();
    crate::inspect::instance_rect(design, inst)
}

#[allow(
    clippy::too_many_lines,
    reason = "one record of the path detail, field by field"
)]
fn path_out(
    t: &Timer,
    (design, index): (&Design, &NetIndex),
    check: Check,
    id: usize,
    p: &Path,
) -> PathOut {
    let l = &p.launch;
    let launch_clock = (l.clock != UNCLOCKED).then(|| l.clock_name.clone());
    let capture_clock = p
        .capture
        .as_ref()
        .filter(|c| c.capture.clock != UNCLOCKED)
        .map(|c| c.clock_name.clone());
    PathOut {
        id,
        check: check.name(),
        startpoint: t.name(l.start),
        endpoint: p.endpoint_name.clone(),
        launch_clock: launch_clock.clone(),
        capture_clock,
        edge: edge(p.rf),
        slack: z(p.slack),
        arrival: z(p.arrival),
        required: z(p.required),
        depth: depth(p),
        delay: z(p.arrival - (l.clock_time + l.latency)),
        launch: LaunchOut {
            clock: launch_clock,
            edge: edge(l.edge),
            kind: match l.kind {
                StartKind::InputPort => "input_port",
                StartKind::Register(_) => "register",
                StartKind::ClockData => "clock_data",
                StartKind::LatchBorrow => "latch_borrow",
            },
            name: l.name.clone(),
            cell: l.cell.clone(),
            edge_time: z(l.clock_time),
            latency: z(l.latency),
            propagated: l.propagated,
            ext_delay: l.ext_delay.map(z),
            borrow: l.borrow.map(z),
        },
        capture: p.capture.as_ref().map(|c| {
            let cap = &c.capture;
            CaptureOut {
                clock: (cap.clock != UNCLOCKED).then(|| c.clock_name.clone()),
                edge: edge(cap.edge),
                kind: match c.kind {
                    EndKind::FlopD => "flop",
                    EndKind::Output => "output_port",
                    EndKind::LatchD => "latch",
                    EndKind::IcgEnable => "clock_gate",
                },
                name: c.name.clone(),
                cell: c.cell.clone(),
                edge_time: z(cap.edge_time),
                latency: z(cap.latency),
                propagated: c.propagated,
                reconvergence_pessimism: None,
                uncertainty: z(cap.unc_delta),
                check: match cap.label {
                    CheckLabel::LibSetup => "lib_setup",
                    CheckLabel::LibHold => "lib_hold",
                    CheckLabel::OutputDelay => "output_delay",
                    CheckLabel::TimeBorrowed => "time_borrowed",
                    CheckLabel::MaxDelay => "max_delay",
                },
                check_delta: z(cap.check_delta),
            }
        }),
        points: p
            .points
            .iter()
            .map(|x| {
                let is_pin = x.kind == PointKind::Pin;
                let (px, py) = if is_pin {
                    place(t, design, index, x.vertex)
                } else {
                    (None, None)
                };
                PointOut {
                    kind: if is_pin { "pin" } else { "net" },
                    pin: x.name.clone(),
                    cell: if is_pin && x.cell.is_some() {
                        instance_of(&x.name)
                    } else {
                        None
                    },
                    master: x.cell.clone(),
                    fanout: x.fanout,
                    cap: x.cap.map(z),
                    slew: finite(x.slew),
                    incr: z(x.incr),
                    arrival: z(x.at),
                    edge: edge(x.rf),
                    x: px,
                    y: py,
                    rect: if is_pin {
                        cell_box(t, design, x.vertex)
                    } else {
                        None
                    },
                }
            })
            .collect(),
        estimated_macros: p.estimated.clone(),
    }
}

fn pin_of(t: &Timer, name: &str) -> Result<VertexId, QueryError> {
    t.vertex(name).ok_or_else(|| {
        QueryError::Name(Diagnostic::new(
            QUERY_NO_PIN,
            format!("the timing graph has no pin or port named `{name}`"),
        ))
    })
}

/// What a walk gave.
struct Walked<T> {
    items: Vec<T>,
    scanned: Option<usize>,
    truncated: bool,
}

impl TimerModel {
    /// The summary, made once by the build.
    #[must_use]
    pub fn summary(&self) -> &Summary {
        &self.summary
    }

    /// Takes the timer for the life of the lease.
    ///
    /// # Errors
    /// [`QueryError::Busy`] while another lease holds it; the caller asks again, never waits.
    pub fn lease<R: std::ops::Deref<Target = TimerModel>>(
        model: R,
    ) -> Result<TimerLease<R>, QueryError> {
        let taken = lock(&model.timer).take();
        match taken {
            Some(timer) => Ok(TimerLease {
                model,
                timer: Some(timer),
            }),
            None => Err(QueryError::Busy),
        }
    }

    /// Runs `f` with the timer taken. For tests of the busy answer.
    #[doc(hidden)]
    pub fn while_locked<R>(&self, f: impl FnOnce() -> R) -> R {
        let held = TimerModel::lease(self);
        f_after(held, f)
    }

    /// The knob values the served timer was built with.
    #[must_use]
    pub fn knobs(&self) -> KnobValues {
        default_knobs(self.summary.wire_model)
    }

    /// The paths `skip` to `skip + take` of the order for `q`, each made by `make` from the
    /// timer and the path (the path is dropped after). Cost: see the module comment.
    fn walk<T>(
        &self,
        q: &PathQuery,
        skip: usize,
        take: usize,
        make: &dyn Fn(&Timer, usize, &Path) -> T,
    ) -> Result<Walked<T>, QueryError> {
        let mut guard = TimerModel::lease(self)?;
        let t: &mut Timer = &mut guard;
        let clock = match &q.clock {
            Some(name) => Some(
                t.resolved()
                    .clocks
                    .iter()
                    .position(|c| &c.name == name)
                    .and_then(|i| u32::try_from(i).ok())
                    .map(ClockId)
                    .ok_or_else(|| {
                        QueryError::Name(Diagnostic::new(
                            QUERY_NO_CLOCK,
                            format!("the constraints define no clock named `{name}`"),
                        ))
                    })?,
            ),
            None => None,
        };
        let endpoint = q.to.as_deref().map(|n| pin_of(t, n)).transpose()?;
        let through = q.through.as_deref().map(|n| pin_of(t, n)).transpose()?;
        let f = PathFilter {
            clock,
            endpoint,
            through,
            tag: None,
            el: q.check.el(),
        };
        let want = skip + take;
        let filtered = q.from.is_some() || q.slack_min.is_some() || q.slack_max.is_some();
        // A slack range walks the paths before it too (in order, none kept); `from` walks up to
        // `scan`.
        let fetch = if q.slack_min.is_some() {
            q.walk.max(want)
        } else if q.from.is_some() {
            q.scan.max(want)
        } else {
            want
        };
        let mut items = Vec::new();
        let (mut walked, mut matched, mut done) = (0_usize, 0_usize, false);
        let mut sink = |t: &Timer, p: Path| -> Result<(), Diagnostic> {
            walked += 1;
            let slack = z(p.slack);
            if q.slack_max.is_some_and(|hi| slack >= hi) {
                // Worst first: no later path is below the range.
                done = true;
                return Err(Diagnostic::new(INVARIANT, "past the range"));
            }
            let keep = q.slack_min.is_none_or(|lo| slack >= lo)
                && q.from
                    .as_ref()
                    .is_none_or(|from| p.launch.name == *from || t.name(p.launch.start) == *from);
            if keep {
                if matched >= skip {
                    items.push(make(t, matched, &p));
                }
                matched += 1;
                if matched >= want {
                    done = true;
                    // Ends the walk: the walk gives no other way to stop.
                    return Err(Diagnostic::new(INVARIANT, "enough paths"));
                }
            }
            Ok(())
        };
        let ended = t.critical_paths_each(fetch, &f, &mut sink);
        if let Err(d) = ended
            && !done
        {
            return Err(QueryError::Timer(d));
        }
        Ok(Walked {
            items,
            scanned: filtered.then_some(walked),
            truncated: filtered && !done && walked >= fetch,
        })
    }

    /// The rows of the worst `q.count` paths, worst first.
    ///
    /// # Errors
    /// [`QueryError::Name`] for a name that is no pin or clock, [`QueryError::Busy`] while
    /// another request walks, [`QueryError::Timer`] for a walk that fails.
    pub fn paths(&self, q: &PathQuery) -> Result<PathsOut, QueryError> {
        let w = self.walk(q, q.skip, q.count, &|t, id, p| {
            let l = &p.launch;
            PathRow {
                id,
                startpoint: t.name(l.start),
                endpoint: p.endpoint_name.clone(),
                launch_clock: (l.clock != UNCLOCKED).then(|| l.clock_name.clone()),
                capture_clock: p
                    .capture
                    .as_ref()
                    .filter(|c| c.capture.clock != UNCLOCKED)
                    .map(|c| c.clock_name.clone()),
                edge: edge(p.rf),
                slack: z(p.slack),
                depth: depth(p),
                delay: z(p.arrival - (l.clock_time + l.latency)),
            }
        })?;
        Ok(PathsOut {
            check: q.check.name(),
            paths: w.items,
            scanned: w.scanned,
            truncated: w.truncated,
        })
    }

    /// The path `n` of the order for `q` in full, or `None` when there are fewer paths.
    ///
    /// # Errors
    /// As [`TimerModel::paths`].
    pub fn path(
        &self,
        design: &Design,
        index: &NetIndex,
        q: &PathQuery,
        n: usize,
    ) -> Result<Option<PathOut>, QueryError> {
        let w = self.walk(q, n, 1, &|t, id, p| {
            path_out(t, (design, index), q.check, id, p)
        })?;
        Ok(w.items.into_iter().next())
    }
}

fn depth(p: &Path) -> u32 {
    u32::try_from(p.points.iter().filter(|x| x.kind == PointKind::Net).count()).unwrap_or(u32::MAX)
}

/// Runs `f` while `held` (a lease or the busy error) is alive.
fn f_after<T, R: std::ops::Deref<Target = TimerModel>>(
    held: Result<TimerLease<R>, QueryError>,
    f: impl FnOnce() -> T,
) -> T {
    let out = f();
    drop(held);
    out
}
