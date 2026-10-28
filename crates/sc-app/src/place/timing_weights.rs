//! Timing-driven net weights for `place.global`: a timer on the positions of the solver.
//!
//! [`TimerWeigher`] is a [`NetWeigher`]. The timer is built once with `Timer::with_source` on
//! a [`PlacedSource`], a timing source that delegates names and structure to the netlist and
//! reads pin locations from a [`PositionBuf`] that the weigher fills. At each due iteration the
//! weigher writes the rounded positions of the solver and the pin offsets into the buffer, tells
//! the timer (`Timer::locations_changed`), updates it, and turns the slack of each net into a
//! weight with the momentum scheme of `DREAMPlace` 4.0 (`sc_place::MomentumWeights`; DP4-22
//! pp. 941-943). The buffer is written only between timer calls, so every read sees one set
//! of positions. See the design page `timing-driven-placement`.

use std::sync::{Arc, Mutex, PoisonError};

use sc_api::diag::Diagnostic;
use sc_core::geom::{Dbu, Point};
use sc_db::Snapshot;
use sc_kernel::{Job, round_dbu};
use sc_place::codes::{TIMING_NEVER_RAN, TIMING_NO_CONSTRAINTS, TIMING_NO_ENDPOINT};
use sc_place::knobs::PlaceTimingKnobs;
use sc_place::{MomentumWeights, NetWeigher, PinOrigin, PlaceModel, criticality};
use sc_timing::codes::NO_LIBRARY;
use sc_timing::source::netlist::NetlistSource;
use sc_timing::source::{Names, ObjectIndex, SrcPin, TimingSource};
use sc_timing::{El, Scenario, Timer, TimingKnobs, WireKnobs};

/// The locations of the pins the timer reads, indexed by source pin number.
#[derive(Debug, Default)]
pub(crate) struct PositionBuf {
    at: Mutex<Vec<Option<Point>>>,
}

impl PositionBuf {
    fn with_len(n: usize) -> Self {
        Self {
            at: Mutex::new(vec![None; n]),
        }
    }

    fn get(&self, pin: SrcPin) -> Option<Point> {
        let at = self.at.lock().unwrap_or_else(PoisonError::into_inner);
        at.get(pin.0 as usize).copied().flatten()
    }

    fn replace(&self, new: Vec<Option<Point>>) {
        *self.at.lock().unwrap_or_else(PoisonError::into_inner) = new;
    }
}

/// The netlist as a timing source whose pin locations come from a [`PositionBuf`].
struct PlacedSource {
    inner: NetlistSource,
    buf: Arc<PositionBuf>,
}

impl TimingSource for PlacedSource {
    fn input(
        &self,
        lib: &sc_timing::delay::PackedLib,
        job: &Job,
    ) -> Result<sc_timing::source::GraphInput, Diagnostic> {
        self.inner.input(lib, job)
    }

    fn objects(&self) -> &dyn ObjectIndex {
        self.inner.objects()
    }

    fn names(&self) -> &dyn Names {
        self.inner.names()
    }

    fn location(&self, pin: SrcPin) -> Option<Point> {
        self.buf.get(pin)
    }
}

/// `PLC0801` unless the design has constraints.
pub(crate) fn require_constraints(snap: &Snapshot) -> Result<(), Diagnostic> {
    if snap.design.constraints.cmds.is_empty() {
        Err(Diagnostic::new(
            TIMING_NO_CONSTRAINTS,
            "`place.timing.enabled` is set and the design has no constraints: read an SDC file with io.read_sdc before place.global",
        ))
    } else {
        Ok(())
    }
}

/// What one timing update saw.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct UpdateStat {
    /// The solver iteration of the update.
    pub iter: usize,
    /// The worst setup slack in ps.
    pub wns: f64,
    /// The total negative setup slack in ps.
    pub tns: f64,
    /// The number of nets with a weight above 1 after the update.
    pub weighted: usize,
    /// The number of nets at `place.timing.weight_max`.
    pub capped: usize,
}

/// A [`NetWeigher`] that times the placement every `interval` iterations from `start_iter` on.
pub(crate) struct TimerWeigher {
    timer: Timer,
    buf: Arc<PositionBuf>,
    /// Source pin number of each model pin slot.
    slot_pin: Vec<u32>,
    /// Number of source pins (the length of the buffer).
    pins: usize,
    /// The graph vertices of the pins of each net, in net order (`net_off` has one more entry).
    net_off: Vec<usize>,
    net_vertex: Vec<u32>,
    state: MomentumWeights,
    weights: Vec<f64>,
    start: usize,
    interval: usize,
    stats: Vec<UpdateStat>,
    notes: Vec<Diagnostic>,
    no_endpoint: bool,
}

impl TimerWeigher {
    /// Builds the timer on the snapshot positions of `m`. `timing` and `wire` are the
    /// `timing` and `wire` knobs; the wire model is Steiner whatever `timing.wire` says,
    /// because a timer that ignores locations gives weights that cannot follow the placement.
    /// The notes of the build are in [`TimerWeigher::take_notes`].
    ///
    /// # Errors
    /// The errors of `Timer::with_source` and `NetlistSource::new`.
    pub(crate) fn new(
        snap: &Snapshot,
        m: &PlaceModel,
        knobs: &PlaceTimingKnobs,
        timing: &TimingKnobs,
        wire: &WireKnobs,
        job: &Job,
    ) -> Result<Self, Diagnostic> {
        let inner = NetlistSource::new(snap)?;
        let libs = snap
            .design
            .libs
            .clone()
            .ok_or_else(|| Diagnostic::new(NO_LIBRARY, "the design has no library set"))?;
        let pin_base = snap.design.pins.len();
        let pins = pin_base as usize + snap.design.ports.len() as usize;
        let slot_pin: Vec<u32> = m
            .pin_origin
            .iter()
            .map(|o| match *o {
                PinOrigin::Inst(p) => p.raw(),
                PinOrigin::Port(p) => pin_base + p.raw(),
            })
            .collect();
        let buf = Arc::new(PositionBuf::with_len(pins));
        buf.replace(Self::locations(m, &m.objs.at, &slot_pin, pins));
        let src = PlacedSource {
            inner,
            buf: Arc::clone(&buf),
        };
        let timing = TimingKnobs {
            wire: "steiner".to_owned(),
            ..timing.clone()
        };
        let (timer, notes) = Timer::with_source(
            Box::new(src),
            &libs,
            &snap.design.constraints,
            &timing,
            wire,
            job,
        )?;
        let graph = timer.graph();
        let mut net_off = vec![0];
        let mut net_vertex = Vec::new();
        for n in 0..m.net_count() {
            for r in m.nets.row(n) {
                net_vertex.extend(graph.vertex(SrcPin(slot_pin[r.slot as usize])));
            }
            net_off.push(net_vertex.len());
        }
        let (start, interval) = knobs.schedule();
        Ok(Self {
            timer,
            buf,
            slot_pin,
            pins,
            net_off,
            net_vertex,
            state: MomentumWeights::new(m.net_count(), knobs.alpha, knobs.weight_max),
            weights: vec![1.0; m.net_count()],
            start,
            interval,
            stats: Vec::new(),
            notes,
            no_endpoint: false,
        })
    }

    /// The location of every pin for object positions `at`: the lower-left corner plus half
    /// the pin offset, rounded down, as the netlist source does.
    fn locations(
        m: &PlaceModel,
        at: &[Point],
        slot_pin: &[u32],
        pins: usize,
    ) -> Vec<Option<Point>> {
        let mut out = vec![None; pins];
        for (o, p) in at.iter().enumerate().take(m.objs.len()) {
            for &slot in m.obj_pins.row(o) {
                let off = m.pin_off2(o, slot as usize, m.objs.orient[o]);
                let f = |a: Dbu, d: i64| Dbu::try_from(i64::from(a) + d.div_euclid(2)).ok();
                if let (Some(x), Some(y)) = (f(p.x, off[0]), f(p.y, off[1])) {
                    out[slot_pin[slot as usize] as usize] = Some(Point { x, y });
                }
            }
        }
        out
    }

    /// The notes and warnings raised so far (the build, the first update, `PLC0802`), once.
    pub(crate) fn take_notes(&mut self) -> Vec<Diagnostic> {
        std::mem::take(&mut self.notes)
    }

    /// What each timing update saw, in order.
    #[cfg(test)]
    pub(crate) fn stats(&self) -> &[UpdateStat] {
        &self.stats
    }

    /// Emits the notes of the timer, `PLC0803` when no update ran in a solver run of `iters`
    /// iterations, and the metrics of every update.
    pub(crate) fn report(&mut self, env: &mut sc_kernel::Env, iters: usize) {
        for n in self.take_notes() {
            env.emit(n);
        }
        if let Some(n) = self.never_ran(iters) {
            env.emit(n);
        }
        for u in &self.stats {
            let it = u32::try_from(u.iter).unwrap_or(u32::MAX);
            env.events.metric(Some(it), "place.timing.wns", u.wns);
            env.events.metric(Some(it), "place.timing.tns", u.tns);
            #[allow(clippy::cast_precision_loss, reason = "a count far below 2^53")]
            {
                env.events
                    .metric(Some(it), "place.timing.weighted", u.weighted as f64);
                env.events
                    .metric(Some(it), "place.timing.capped", u.capped as f64);
            }
        }
    }

    /// `PLC0803` when no timing update ran in a solver run of `iters` iterations.
    fn never_ran(&self, iters: usize) -> Option<Diagnostic> {
        (self.stats.is_empty() && !self.no_endpoint).then(|| {
            Diagnostic::new(
                TIMING_NEVER_RAN,
                format!(
                    "global placement ran {iters} iterations and place.timing.start_iter is {}, so no net was weighted",
                    self.start
                ),
            )
        })
    }

    fn update(
        &mut self,
        iter: usize,
        x: &[f64],
        y: &[f64],
        m: &PlaceModel,
        job: &Job,
    ) -> Result<(), Diagnostic> {
        if self.no_endpoint {
            return Ok(());
        }
        // `global` clamps every position into the region, so a position rounds; the snapshot
        // position stands in only for a value that cannot occur.
        let at: Vec<Point> = m
            .objs
            .at
            .iter()
            .enumerate()
            .map(|(i, p)| Point {
                x: round_dbu(x[i]).unwrap_or(p.x),
                y: round_dbu(y[i]).unwrap_or(p.y),
            })
            .collect();
        self.buf
            .replace(Self::locations(m, &at, &self.slot_pin, self.pins));
        self.timer.locations_changed()?;
        self.timer.update(job)?;
        if self.stats.is_empty() && !self.no_endpoint {
            self.notes.extend(self.timer.notes()?.iter().cloned());
        }
        let (wns, tns) = self.timer.wns_tns(Scenario(0), El::Late)?;
        let Some(wns) = wns else {
            if !self.no_endpoint {
                self.no_endpoint = true;
                self.notes.push(Diagnostic::new(
                    TIMING_NO_ENDPOINT,
                    format!(
                        "no constrained endpoint among {} endpoints; every net weight stays 1",
                        self.timer.endpoints().len()
                    ),
                ));
            }
            return Ok(());
        };
        let pin_slack = self.timer.pin_slack_all(Scenario(0), El::Late)?;
        let net_slack: Vec<f64> = (0..self.weights.len())
            .map(|n| {
                self.net_vertex[self.net_off[n]..self.net_off[n + 1]]
                    .iter()
                    .fold(f64::INFINITY, |a, &v| a.min(pin_slack[v as usize]))
            })
            .collect();
        self.state.update(&criticality(&net_slack, wns));
        self.weights = self.state.weights();
        self.stats.push(UpdateStat {
            iter,
            wns,
            tns,
            weighted: self.weights.iter().filter(|&&w| w > 1.0).count(),
            capped: self.state.capped(),
        });
        Ok(())
    }
}

impl NetWeigher for TimerWeigher {
    fn due(&self, iter: usize) -> bool {
        iter >= 1 && iter >= self.start && (iter - self.start).is_multiple_of(self.interval)
    }

    fn weights(
        &mut self,
        iter: usize,
        x: &[f64],
        y: &[f64],
        m: &PlaceModel,
        job: &Job,
    ) -> Result<Vec<f64>, Diagnostic> {
        if self.due(iter) {
            self.update(iter, x, y, m, job)?;
        }
        Ok(self.weights.clone())
    }
}

#[cfg(test)]
mod tests;
