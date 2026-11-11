//! Timing-driven net weights for `place.global`: a timer on the positions of the solver.
//!
//! [`TimerWeigher`] is a [`NetWeigher`]. The timer is built once with `Timer::with_source` on
//! a [`PlacedSource`], a timing source that delegates names and structure to the netlist and
//! reads pin locations from a [`PositionBuf`] that the weigher fills. At each due iteration the
//! weigher writes the rounded positions of the solver and the pin offsets into the buffer, tells
//! the timer (`Timer::locations_changed`, which builds the wire model of every net again), runs
//! a full update of the values (`Timer::update_full`: every cell moved, so the incremental
//! frontier would be the whole graph, and the full passes are faster on it), and turns the
//! slack of each net into a weight with the momentum scheme of `DREAMPlace` 4.0
//! (`sc_place::MomentumWeights`; DP4-22 pp. 941-943). The buffer is written only between timer
//! calls, so every read sees one set of positions. See the design page
//! `timing-driven-placement`.

use std::sync::{Arc, PoisonError, RwLock};

use sc_api::diag::Diagnostic;
use sc_core::geom::{Dbu, Point};
use sc_core::id::PortId;
use sc_db::Snapshot;
use sc_kernel::{Job, round_dbu};
use sc_place::codes::{
    TIMING_NEVER_RAN, TIMING_NO_CONSTRAINTS, TIMING_NO_ENDPOINT, TIMING_NO_NEGATIVE_SLACK,
    TIMING_OVERFLOW_NOT_REACHED, TIMING_WIRE_OVERRIDDEN,
};
use sc_place::knobs::PlaceTimingKnobs;
use sc_place::{MomentumWeights, NetWeigher, PinOrigin, PlaceModel, criticality};
use sc_timing::codes::NO_LIBRARY;
use sc_timing::para::Placed;
use sc_timing::source::netlist::NetlistSource;
use sc_timing::source::{Names, ObjectIndex, SrcPin, TimingSource};
use sc_timing::{El, Estimator, Scenario, Timer, TimingKnobs, WireKnobs};

/// The locations of the pins the timer reads, indexed by source pin number. The array is
/// replaced as a whole between timer calls, while the timer is idle, so a read sees one set.
#[derive(Debug)]
pub(crate) struct PositionBuf {
    at: RwLock<Vec<Option<Point>>>,
}

impl PositionBuf {
    fn with_len(n: usize) -> Self {
        Self {
            at: RwLock::new(vec![None; n]),
        }
    }

    fn get(&self, pin: SrcPin) -> Option<Point> {
        let at = self.at.read().unwrap_or_else(PoisonError::into_inner);
        at.get(pin.0 as usize).copied().flatten()
    }

    fn replace(&self, new: Vec<Option<Point>>) {
        *self.at.write().unwrap_or_else(PoisonError::into_inner) = new;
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

    /// The positions are the buffer's; `at` is not read.
    fn location(&self, pin: SrcPin, _at: &Placed<'_>) -> Option<Point> {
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

/// The ports that have no I/O pin yet (the pin steps come after a first global placement, so
/// that the pin assignment sees where the cells are). The model leaves them out and the timer
/// needs a place for every pin, so a port sits at the mean place of the other pins of its net
/// (its wire is then the net without the port), at the centre of the region when no other pin
/// of the net is placed. Built once; the places are read at every update.
struct LoosePorts {
    /// Per port: its source pin, and the source pins of the placed pins of its net.
    ports: Vec<(u32, Vec<u32>)>,
    /// The centre of the region.
    centre: Point,
}

impl LoosePorts {
    fn new(snap: &Snapshot, placed: &[Option<Point>], m: &PlaceModel) -> Self {
        let d = &snap.design;
        let pin_base = d.pins.len();
        let mut by_net: std::collections::HashMap<u32, usize> = std::collections::HashMap::new();
        let mut ports: Vec<(u32, Vec<u32>)> = Vec::new();
        for p in 0..d.ports.len() {
            let src = pin_base + p;
            if placed.get(src as usize).copied().flatten().is_some() {
                continue;
            }
            let Some(net) = d
                .ports
                .net_of(PortId::new(p))
                .filter(|&n| d.nets.is_alive(n))
            else {
                continue;
            };
            by_net.insert(net.raw(), ports.len());
            ports.push((src, Vec::new()));
        }
        if !ports.is_empty() {
            for p in 0..d.pins.len() {
                let inst = *d.pins.inst.get(p);
                if !*d.pins.alive.get(p) || !d.insts.is_alive(inst) {
                    continue;
                }
                let Some(net) = *d.pins.net.get(p) else {
                    continue;
                };
                if let Some(&i) = by_net.get(&net.raw())
                    && placed[p as usize].is_some()
                {
                    ports[i].1.push(p);
                }
            }
        }
        let r = m.region;
        let mid = |a: Dbu, b: Dbu| {
            Dbu::try_from((i64::from(a) + i64::from(b)).div_euclid(2)).unwrap_or(a)
        };
        Self {
            ports,
            centre: Point {
                x: mid(r.lo.x, r.hi.x),
                y: mid(r.lo.y, r.hi.y),
            },
        }
    }

    /// Gives every port of the list its place in `at`.
    fn fill(&self, at: &mut [Option<Point>]) {
        for (src, peers) in &self.ports {
            let (mut sx, mut sy, mut n) = (0_i64, 0_i64, 0_i64);
            for &q in peers {
                if let Some(p) = at[q as usize] {
                    sx += i64::from(p.x);
                    sy += i64::from(p.y);
                    n += 1;
                }
            }
            at[*src as usize] = Some(if n == 0 {
                self.centre
            } else {
                let f = |s: i64, c: Dbu| Dbu::try_from(s.div_euclid(n)).unwrap_or(c);
                Point {
                    x: f(sx, self.centre.x),
                    y: f(sy, self.centre.y),
                }
            });
        }
    }
}

/// What one timing update saw.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct UpdateStat {
    /// The metric prefix of the solver phase of the update (`place.global`, or
    /// `place.global.cgp` in mixed size).
    pub phase: String,
    /// The iteration of the update, counted from 1 in its phase.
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

/// A [`NetWeigher`] that times the placement every `interval` iterations from the first
/// iteration at or after `start_iter` that starts at an overflow of at most `start_overflow`.
pub(crate) struct TimerWeigher {
    timer: Timer,
    /// The estimator the wire models of the timer come from.
    para: Estimator,
    /// The snapshot the timer was built on: its committed placement is the view the timer is
    /// given, which the source ignores (its positions are the buffer's).
    snap: Snapshot,
    buf: Arc<PositionBuf>,
    /// Source pin number of each model pin slot.
    slot_pin: Vec<u32>,
    /// The ports with no I/O pin yet.
    loose: LoosePorts,
    /// Number of source pins (the length of the buffer).
    pins: usize,
    /// The graph vertices of the pins of each net, in net order (`net_off` has one more entry).
    net_off: Vec<usize>,
    net_vertex: Vec<u32>,
    state: MomentumWeights,
    weights: Vec<f64>,
    start: usize,
    start_overflow: f64,
    interval: usize,
    /// The iteration of the first update in the current phase, once found.
    first: Option<usize>,
    /// The lowest overflow `due` was asked with from `start` on, over all phases.
    lowest: f64,
    stats: Vec<UpdateStat>,
    notes: Vec<Diagnostic>,
    no_endpoint: bool,
    /// The metric prefix of the phase the solver is in.
    phase: String,
    /// The work units the timer charged to the job: the build and every update.
    work: u64,
    /// The incremental update (`Timer::update`) in place of the full one, as a reference for
    /// the test that the two give the same weights.
    #[cfg(test)]
    incremental: bool,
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
        let mut first = Self::locations(m, &m.objs.at, &slot_pin, pins);
        let loose = LoosePorts::new(snap, &first, m);
        loose.fill(&mut first);
        buf.replace(first);
        let src = PlacedSource {
            inner,
            buf: Arc::clone(&buf),
        };
        let user_wire = timing.wire.clone();
        let timing = TimingKnobs {
            wire: "steiner".to_owned(),
            ..timing.clone()
        };
        let before = job.progress().done;
        let mut para = Estimator::new();
        let (timer, mut notes) = Timer::with_source(
            Box::new(src),
            &sc_db::DesignPlacement::new(snap),
            &mut para,
            &libs,
            &snap.design.constraints,
            &timing,
            wire,
            None,
            job,
        )?;
        let work = job.progress().done.saturating_sub(before);
        if user_wire != "steiner" {
            notes.push(Diagnostic::new(
                TIMING_WIRE_OVERRIDDEN,
                format!(
                    "place.timing.enabled times the placement with the steiner wire model; timing.wire is {user_wire} and is not used here"
                ),
            ));
        }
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
            para,
            snap: snap.clone(),
            buf,
            slot_pin,
            loose,
            pins,
            net_off,
            net_vertex,
            state: MomentumWeights::new(m.net_count(), knobs.alpha, knobs.weight_max),
            weights: vec![1.0; m.net_count()],
            start,
            start_overflow: knobs.start_overflow,
            interval,
            first: None,
            lowest: f64::INFINITY,
            stats: Vec::new(),
            notes,
            no_endpoint: false,
            phase: "place.global".to_owned(),
            work,
            #[cfg(test)]
            incremental: false,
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

    /// Emits the notes of the timer, `PLC0803` when no phase reached `start_iter`, `PLC0805`
    /// when one did but no iteration from there on started at `start_overflow`, and
    /// the metrics: `place.timing.<name>` for the first phase and `place.timing.cgp.<name>`
    /// for cGP (the suffix of the solver prefix after `place.global`), per update, and
    /// `place.timing.work`. `phases` gives the metric prefix and the iterations of each solver
    /// phase that has a weigher.
    pub(crate) fn report(&mut self, env: &mut sc_kernel::Env, phases: &[(&str, usize)]) {
        for n in self.take_notes() {
            env.emit(n);
        }
        if let Some(n) = self.never_ran(phases) {
            env.emit(n);
        }
        if let Some(n) = self.never_negative() {
            env.emit(n);
        }
        for u in &self.stats {
            let it = u32::try_from(u.iter).unwrap_or(u32::MAX);
            let base = format!(
                "place.timing{}",
                u.phase.strip_prefix("place.global").unwrap_or(&u.phase)
            );
            env.events.metric(Some(it), &format!("{base}.wns"), u.wns);
            env.events.metric(Some(it), &format!("{base}.tns"), u.tns);
            #[allow(clippy::cast_precision_loss, reason = "a count far below 2^53")]
            {
                env.events
                    .metric(Some(it), &format!("{base}.weighted"), u.weighted as f64);
                env.events
                    .metric(Some(it), &format!("{base}.capped"), u.capped as f64);
            }
        }
        #[allow(clippy::cast_precision_loss, reason = "work units far below 2^53")]
        env.events
            .metric(None, "place.timing.work", self.work as f64);
    }

    /// `PLC0806` when timing updates ran and none saw a negative worst slack, so no weight
    /// changed.
    fn never_negative(&self) -> Option<Diagnostic> {
        let lowest = self.stats.iter().map(|u| u.wns).reduce(f64::min)?;
        if lowest < 0.0 {
            return None;
        }
        Some(Diagnostic::new(
            TIMING_NO_NEGATIVE_SLACK,
            format!(
                "{} timing updates saw a worst setup slack of at least {lowest} ps, so no net was weighted; the timer times the placement with the timing and wire knobs of the step, which decide how much slack the nets lose to their wires",
                self.stats.len()
            ),
        ))
    }

    /// `PLC0803` or `PLC0805` when no timing update ran in any phase of `phases`.
    fn never_ran(&self, phases: &[(&str, usize)]) -> Option<Diagnostic> {
        if !self.stats.is_empty() || self.no_endpoint {
            return None;
        }
        let ran = match phases {
            [(_, n)] => format!("{n} iterations"),
            _ => phases
                .iter()
                .map(|(p, n)| format!("{n} iterations in {p}"))
                .collect::<Vec<_>>()
                .join(" and "),
        };
        if phases.iter().all(|&(_, n)| n < self.start) {
            return Some(Diagnostic::new(
                TIMING_NEVER_RAN,
                format!(
                    "global placement ran {ran} and place.timing.start_iter is {}, so no net was weighted",
                    self.start
                ),
            ));
        }
        Some(Diagnostic::new(
            TIMING_OVERFLOW_NOT_REACHED,
            format!(
                "global placement ran {ran} and none from place.timing.start_iter {} on started at an overflow of at most place.timing.start_overflow {} (the lowest was {}), so no net was weighted",
                self.start, self.start_overflow, self.lowest
            ),
        ))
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
        let mut placed = Self::locations(m, &at, &self.slot_pin, self.pins);
        self.loose.fill(&mut placed);
        self.buf.replace(placed);
        let before = job.progress().done;
        self.timer
            .locations_changed(&sc_db::DesignPlacement::new(&self.snap), &mut self.para)?;
        #[cfg(test)]
        let updated = if self.incremental {
            self.timer.update(job)
        } else {
            self.timer.update_full(job)
        };
        #[cfg(not(test))]
        let updated = self.timer.update_full(job);
        self.work += job.progress().done.saturating_sub(before);
        updated?;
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
        self.state.update(wns, &criticality(&net_slack, wns));
        self.weights = self.state.weights();
        self.stats.push(UpdateStat {
            phase: self.phase.clone(),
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
    fn phase(&mut self, prefix: &str) {
        prefix.clone_into(&mut self.phase);
        self.first = None;
    }

    fn due(&mut self, iter: usize, overflow: f64) -> bool {
        if iter < 1 || iter < self.start {
            return false;
        }
        let first = if let Some(f) = self.first {
            f
        } else {
            self.lowest = self.lowest.min(overflow);
            if overflow > self.start_overflow {
                return false;
            }
            self.first = Some(iter);
            iter
        };
        (iter - first).is_multiple_of(self.interval)
    }

    fn weights(
        &mut self,
        iter: usize,
        x: &[f64],
        y: &[f64],
        m: &PlaceModel,
        job: &Job,
    ) -> Result<Vec<f64>, Diagnostic> {
        // The solver calls this only at iteration 0 and at iterations `due` accepted.
        if iter >= 1 {
            self.update(iter, x, y, m, job)?;
        }
        Ok(self.weights.clone())
    }
}

#[cfg(test)]
mod tests;
