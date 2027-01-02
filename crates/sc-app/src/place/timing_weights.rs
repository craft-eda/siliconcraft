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

use craft_api::diag::Diagnostic;
use craft_api::knob::Knobs as _;
use craft_core::geom::{Dbu, Point};
use craft_db::Snapshot;
use craft_kernel::{Job, round_dbu};
use sc_place::codes::{
    TIMING_NEVER_RAN, TIMING_NO_ENDPOINT, TIMING_NO_NEGATIVE_SLACK, TIMING_OVERFLOW_NOT_REACHED,
    TIMING_PORTS_UNPLACED, TIMING_UNCONSTRAINED, TIMING_WIRE_OVERRIDDEN,
};
use sc_place::knobs::PlaceTimingKnobs;
use sc_place::{
    MomentumWeights, NetWeigher, PinOrigin, PlaceModel, criticality, rank, slack_threshold,
};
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

/// The note `PLC0808` when the model left out connected ports for want of a placed I/O pin
/// (`notes` are the notes of `PlaceModel::build`): global placement then runs without timing
/// weights. `None` when every connected port has its pin.
pub(crate) fn ports_unplaced(notes: &[Diagnostic]) -> Option<Diagnostic> {
    let n = notes.iter().find(|n| n.code().as_str() == "PLC0006")?;
    Some(Diagnostic::new(
        TIMING_PORTS_UNPLACED,
        format!(
            "`place.timing.enabled` is on and {}: placed without timing weights; place the I/O pins (floorplan.place_pins) before place.global to weight the nets, or set place.timing.enabled to false",
            n.message
        ),
    ))
}

/// The note `PLC0807` when the design has no constraints: global placement then runs without
/// timing weights. `None` when the design has constraints.
pub(crate) fn unconstrained(snap: &Snapshot) -> Option<Diagnostic> {
    if craft_db::scenarios::timed_constraints(&snap.design)
        .cmds
        .is_empty()
    {
        Some(Diagnostic::new(
            TIMING_UNCONSTRAINED,
            "`place.timing.enabled` is on and the design has no constraints: placed without timing weights; read an SDC file with io.read_sdc before place.global to weight the nets, or set place.timing.enabled to false",
        ))
    } else {
        None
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
    /// How well the weights rank the nets by criticality ([`sc_place::rank`]); `None`
    /// when no net is near criticality 1 or none near 0.5.
    pub rank: Option<f64>,
    /// The number of nets this update gave a criticality above 0 (at most the share
    /// `place.timing.net_share` of the constrained nets).
    pub critical: usize,
    /// The slack in ps the criticality of the update is measured from
    /// ([`sc_place::slack_threshold`]).
    pub threshold: f64,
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
    /// Number of source pins (the length of the buffer).
    pins: usize,
    /// The graph vertices of the pins of each net, in net order (`net_off` has one more entry).
    net_off: Vec<usize>,
    net_vertex: Vec<u32>,
    state: MomentumWeights,
    weights: Vec<f64>,
    /// `place.timing.net_share`.
    share: f64,
    start: usize,
    start_overflow: f64,
    interval: usize,
    /// The iteration of the first update in the current phase, once found.
    first: Option<usize>,
    /// The descent that goes on is an inflation pass: the next call of `due` updates.
    pass: PassState,
    /// The lowest overflow `due` was asked with from `start` on, over all phases.
    lowest: f64,
    stats: Vec<UpdateStat>,
    notes: Vec<Diagnostic>,
    no_endpoint: bool,
    /// The metric prefix of the phase the solver is in.
    phase: String,
    /// The iterations of the phase before the current descent (inflation rounds).
    base: usize,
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
        buf.replace(Self::locations(
            m,
            &m.objs.at,
            &m.objs.orient,
            &slot_pin,
            pins,
        ));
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
            &craft_db::DesignPlacement::new(snap),
            &mut para,
            &libs,
            &craft_db::scenarios::timed_constraints(&snap.design),
            &timing,
            wire,
            None,
            job,
        )?;
        let work = job.progress().done.saturating_sub(before);
        if user_wire != "steiner" && user_wire != "auto" {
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
            pins,
            net_off,
            net_vertex,
            state: MomentumWeights::new(m.net_count(), knobs.alpha, knobs.weight_max),
            weights: vec![1.0; m.net_count()],
            share: knobs.net_share,
            start,
            start_overflow: knobs.start_overflow,
            interval,
            first: None,
            pass: PassState::Outside,
            lowest: f64::INFINITY,
            stats: Vec::new(),
            notes,
            no_endpoint: false,
            phase: "place.global".to_owned(),
            base: 0,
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
        orient: &[craft_core::geom::Orient],
        slot_pin: &[u32],
        pins: usize,
    ) -> Vec<Option<Point>> {
        let mut out = vec![None; pins];
        for (o, p) in at.iter().enumerate().take(m.objs.len()) {
            for &slot in m.obj_pins.row(o) {
                let off = m.pin_off2(o, slot as usize, orient[o]);
                let f = |a: Dbu, d: i64| Dbu::try_from(i64::from(a) + d.div_euclid(2)).ok();
                if let (Some(x), Some(y)) = (f(p.x, off[0]), f(p.y, off[1])) {
                    out[slot_pin[slot as usize] as usize] = Some(Point { x, y });
                }
            }
        }
        out
    }

    /// The worst setup slack and the total negative setup slack in ps at the positions `at` and
    /// orientations `orient` of the objects of `m`: the positions are written into the buffer,
    /// the wire models are built again and the values are updated in full. The timer, its
    /// constraints and its wire model are those of the weights. `None` for the worst slack when
    /// no endpoint is constrained.
    ///
    /// # Errors
    /// The errors of the update.
    pub(crate) fn figures_at(
        &mut self,
        m: &PlaceModel,
        at: &[Point],
        orient: &[craft_core::geom::Orient],
        job: &Job,
    ) -> Result<(Option<f64>, f64), Diagnostic> {
        self.buf
            .replace(Self::locations(m, at, orient, &self.slot_pin, self.pins));
        self.timer
            .locations_changed(&craft_db::DesignPlacement::new(&self.snap), &mut self.para)?;
        self.timer.update_full(job)?;
        self.timer.wns_tns(Scenario::WORST, El::Late)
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
    pub(crate) fn report(&mut self, env: &mut craft_kernel::Env, phases: &[(&str, usize)]) {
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
                env.events
                    .metric(Some(it), &format!("{base}.critical"), u.critical as f64);
            }
            if let Some(r) = u.rank {
                env.events.metric(Some(it), &format!("{base}.rank"), r);
            }
            env.events
                .metric(Some(it), &format!("{base}.threshold"), u.threshold);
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
                "{n} timing {updates} saw a worst setup slack of at least {lowest} ps, so no net was weighted: either the design meets timing at this placement, or the timer has no wire resistance and capacitance (the `wire.*` knobs of the step) and sees shorter delays than the steps that judge the placement",
                n = self.stats.len(),
                updates = if self.stats.len() == 1 {
                    "update"
                } else {
                    "updates"
                }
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
        self.buf.replace(Self::locations(
            m,
            &at,
            &m.objs.orient,
            &self.slot_pin,
            self.pins,
        ));
        let before = job.progress().done;
        self.timer
            .locations_changed(&craft_db::DesignPlacement::new(&self.snap), &mut self.para)?;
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
        let (wns, tns) = self.timer.wns_tns(Scenario::WORST, El::Late)?;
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
        let pin_slack = self.timer.pin_slack_all(Scenario::WORST, El::Late)?;
        let net_slack: Vec<f64> = (0..self.weights.len())
            .map(|n| {
                self.net_vertex[self.net_off[n]..self.net_off[n + 1]]
                    .iter()
                    .fold(f64::INFINITY, |a, &v| a.min(pin_slack[v as usize]))
            })
            .collect();
        let threshold = slack_threshold(&net_slack, self.share);
        let crit = criticality(&net_slack, wns, threshold);
        self.state.update(wns, &crit);
        self.weights = self.state.weights();
        self.stats.push(UpdateStat {
            phase: self.phase.clone(),
            iter: self.base + iter,
            wns,
            tns,
            weighted: self.weights.iter().filter(|&&w| w > 1.0).count(),
            capped: self.state.capped(),
            rank: rank(&self.weights, &crit),
            critical: crit.iter().filter(|&&c| c > 0.0).count(),
            threshold,
        });
        Ok(())
    }
}

/// The timing weights of a legalisation or detailed placement: one timer on the committed
/// positions of the model, one full update.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct StepWeights {
    /// The weight of every net in units of `sc_place::WEIGHT_ONE`: `1 + c`, `c` the worst
    /// slack of the pins of the net over the worst slack (0 for slack 0 or more).
    pub net: Vec<u32>,
    /// The weight of every object in units of `sc_place::WEIGHT_ONE`: `1 + c`, `c` the worst
    /// slack of the pins of the object over the worst slack.
    pub obj: Vec<i64>,
    /// The worst setup slack the timer saw, in ps.
    pub wns_ps: f64,
    /// The total negative setup slack the timer saw, in ps.
    pub tns_ps: f64,
    /// The nets with a weight above 1.
    pub weighted_nets: u64,
    /// The objects with a weight above 1.
    pub weighted_objs: u64,
}

/// The weights of a step and the timer that gave them.
pub(crate) type KeptWeights = (StepWeights, TimerWeigher);

/// `1 + c` in fixed point, `c` the criticality of `slack` against `wns` (`sc_place::criticality`;
/// 0 for a slack that is not finite or not negative). The transform is the first update of
/// [`MomentumWeights`] (`exp(ln(1 + c))`). The slack of a pin is that of an endpoint it reaches,
/// so it is never below the worst slack and `c` is at most 1; the clamp below only keeps the
/// rounding inside `WEIGHT_ONE..=WEIGHT_MAX`.
fn fixed_weight(slack: f64, wns: f64) -> u32 {
    let c = criticality(&[slack], wns, 0.0)[0];
    let one = f64::from(sc_place::WEIGHT_ONE);
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "a value from WEIGHT_ONE to 2 WEIGHT_ONE"
    )]
    let w = (one * (1.0 + c)).round() as u32;
    w.clamp(sc_place::WEIGHT_ONE, sc_place::WEIGHT_MAX)
}

/// Builds the timer of a placement step (`knob` is the name of its switch, for the messages;
/// the `timing` and `wire` knobs are read from `knobs` only when the timer is built)
/// and gives the net and object weights at the committed positions of `m`. `model_notes` are
/// the notes of `PlaceModel::build`. Returns `None` with the note or warning that says why
/// (`PLC0809` no constraints, `PLC0810` ports without a placed I/O pin, `PLC0811` no negative
/// slack, `PLC0813` no constrained endpoint); the notes of the timer build come too. The
/// timer uses the Steiner wire model whatever `timing.wire` says, as in `place.global`.
///
/// # Errors
/// The errors of the timer build and update.
#[cfg(test)]
pub(crate) fn step_weights(
    snap: &Snapshot,
    m: &PlaceModel,
    model_notes: &[Diagnostic],
    knobs: &craft_api::knob::KnobValues,
    knob: &str,
    job: &Job,
) -> Result<(Option<StepWeights>, Vec<Diagnostic>), Diagnostic> {
    let (w, notes) = step_weights_keep(snap, m, model_notes, knobs, knob, job)?;
    Ok((w.map(|(w, _)| w), notes))
}

/// `step_weights` that gives the timer too, so that the step can time its result
/// ([`TimerWeigher::figures_at`]).
///
/// # Errors
/// As `step_weights`.
pub(crate) fn step_weights_keep(
    snap: &Snapshot,
    m: &PlaceModel,
    model_notes: &[Diagnostic],
    knobs: &craft_api::knob::KnobValues,
    knob: &str,
    job: &Job,
) -> Result<(Option<KeptWeights>, Vec<Diagnostic>), Diagnostic> {
    use sc_place::codes::{
        STEP_TIMING_NO_ENDPOINT, STEP_TIMING_NO_NEGATIVE_SLACK, STEP_TIMING_PORTS_UNPLACED,
        STEP_TIMING_UNCONSTRAINED,
    };
    if craft_db::scenarios::timed_constraints(&snap.design)
        .cmds
        .is_empty()
    {
        let d = Diagnostic::new(
            STEP_TIMING_UNCONSTRAINED,
            format!(
                "`{knob}` is on and the design has no constraints: the step runs without timing weights; read an SDC file with io.read_sdc first, or set {knob} to false"
            ),
        );
        return Ok((None, vec![d]));
    }
    if let Some(n) = model_notes.iter().find(|n| n.code().as_str() == "PLC0006") {
        let d = Diagnostic::new(
            STEP_TIMING_PORTS_UNPLACED,
            format!(
                "`{knob}` is on and {}: the step runs without timing weights; place the I/O pins first, or set {knob} to false",
                n.message
            ),
        );
        return Ok((None, vec![d]));
    }
    let timing = TimingKnobs::from_values(knobs)?;
    let wire = WireKnobs::from_values(knobs)?;
    let mut w = TimerWeigher::new(snap, m, &PlaceTimingKnobs::default(), &timing, &wire, job)?;
    // The Steiner model is the step's documented choice; the global placement note does not
    // apply.
    let mut notes: Vec<Diagnostic> = w
        .take_notes()
        .into_iter()
        .filter(|n| n.code() != TIMING_WIRE_OVERRIDDEN)
        .collect();
    w.timer.update_full(job)?;
    notes.extend(w.timer.notes()?.iter().cloned());
    let (wns, tns) = w.timer.wns_tns(Scenario::WORST, El::Late)?;
    let wns = match wns {
        Some(v) if v < 0.0 => v,
        Some(v) => {
            notes.push(Diagnostic::new(
                STEP_TIMING_NO_NEGATIVE_SLACK,
                format!("`{knob}` is on and the worst slack is {v} ps: every timing weight is 1"),
            ));
            return Ok((None, notes));
        }
        None => {
            notes.push(Diagnostic::new(
                STEP_TIMING_NO_ENDPOINT,
                format!(
                    "`{knob}` is on and there is no constrained endpoint among {} endpoints: every timing weight is 1",
                    w.timer.endpoints().len()
                ),
            ));
            return Ok((None, notes));
        }
    };
    let pin_slack = w.timer.pin_slack_all(Scenario::WORST, El::Late)?;
    let slack_of = |v: u32| pin_slack[v as usize];
    let mut net = vec![sc_place::WEIGHT_ONE; m.net_count()];
    craft_kernel::for_chunks_mut(&mut net, WEIGHT_GRAIN, |start, chunk| {
        for (k, out) in chunk.iter_mut().enumerate() {
            let n = start + k;
            let s = w.net_vertex[w.net_off[n]..w.net_off[n + 1]]
                .iter()
                .fold(f64::INFINITY, |a, &v| a.min(slack_of(v)));
            *out = fixed_weight(s, wns);
        }
    });
    let graph = w.timer.graph();
    let mut obj = vec![i64::from(sc_place::WEIGHT_ONE); m.objs.len()];
    craft_kernel::for_chunks_mut(&mut obj, WEIGHT_GRAIN, |start, chunk| {
        for (k, out) in chunk.iter_mut().enumerate() {
            let s = m
                .obj_pins
                .row(start + k)
                .iter()
                .filter_map(|&slot| graph.vertex(SrcPin(w.slot_pin[slot as usize])))
                .fold(f64::INFINITY, |a, v| a.min(slack_of(v)));
            *out = i64::from(fixed_weight(s, wns));
        }
    });
    let one = sc_place::WEIGHT_ONE;
    let weighted_nets = net.iter().filter(|&&v| v > one).count() as u64;
    let weighted_objs = obj.iter().filter(|&&v| v > i64::from(one)).count() as u64;
    Ok((
        Some((
            StepWeights {
                net,
                obj,
                wns_ps: wns,
                tns_ps: tns,
                weighted_nets,
                weighted_objs,
            },
            w,
        )),
        notes,
    ))
}

/// `step_weights` for a command: in the optional phase `timer`, with its notes emitted.
///
/// # Errors
/// As `step_weights`.
pub(crate) fn step_weights_in(
    ctx: &mut craft_kernel::Ctx,
    snap: &Snapshot,
    m: &PlaceModel,
    model_notes: &[Diagnostic],
    knob: &str,
) -> Result<Option<StepWeights>, Diagnostic> {
    Ok(step_weights_keep_in(ctx, snap, m, model_notes, knob)?.map(|(w, _)| w))
}

/// [`step_weights_in`] that gives the timer too.
///
/// # Errors
/// As `step_weights`.
pub(crate) fn step_weights_keep_in(
    ctx: &mut craft_kernel::Ctx,
    snap: &Snapshot,
    m: &PlaceModel,
    model_notes: &[Diagnostic],
    knob: &str,
) -> Result<Option<KeptWeights>, Diagnostic> {
    let _p = ctx.env.live.phase("timer");
    let (w, notes) = step_weights_keep(snap, m, model_notes, &ctx.env.knobs, knob, &ctx.env.job)?;
    for n in notes {
        ctx.env.emit(n);
    }
    Ok(w)
}

/// Nets or objects per task of the weights of a placement step.
const WEIGHT_GRAIN: usize = 4096;

/// The state of a [`TimerWeigher`] that decides its later updates. The update statistics are
/// the record of what ran and stay.
struct Saved {
    state: MomentumWeights,
    weights: Vec<f64>,
    first: Option<usize>,
    lowest: f64,
    phase: String,
    base: usize,
}

/// Where the descent is in an inflation pass.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PassState {
    /// Not a pass: the interval of the knob.
    Outside,
    /// The next call of `due` is the first iteration of a pass.
    Start,
    /// Later iterations of a pass: the interval is [`PASS_INTERVAL`].
    Inside,
}

/// The iterations between two updates inside an inflation pass (ours: no published schedule
/// has restarts; measured on the design page). A pass runs about 6 iterations from its
/// restart, so the interval of the papers (15) would give one update in three passes.
const PASS_INTERVAL: usize = 3;

impl NetWeigher for TimerWeigher {
    fn phase(&mut self, prefix: &str) {
        prefix.clone_into(&mut self.phase);
        self.first = None;
    }

    fn save(&self) -> Option<Box<dyn std::any::Any>> {
        Some(Box::new(Saved {
            state: self.state.clone(),
            weights: self.weights.clone(),
            first: self.first,
            lowest: self.lowest,
            phase: self.phase.clone(),
            base: self.base,
        }))
    }

    fn restore(&mut self, state: &dyn std::any::Any) {
        self.pass = PassState::Outside;
        if let Some(s) = state.downcast_ref::<Saved>() {
            self.state = s.state.clone();
            self.weights.clone_from(&s.weights);
            self.first = s.first;
            self.lowest = s.lowest;
            self.phase.clone_from(&s.phase);
            self.base = s.base;
        }
    }

    fn iter_base(&mut self, base: usize) {
        self.base = base;
    }

    fn pass(&mut self) {
        self.pass = PassState::Start;
    }

    fn due(&mut self, iter: usize, overflow: f64) -> bool {
        if iter < 1 || iter < self.start {
            return false;
        }
        // The first iteration of an inflation pass: the placement was measured at new sizes and
        // the run has few iterations between two passes, so the schedule by iterations restarts
        // here (ours: no published schedule has restarts; see the design page).
        if self.pass == PassState::Start {
            self.pass = PassState::Inside;
            if self.first.is_some() {
                self.first = Some(iter);
                return true;
            }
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
        let interval = if self.pass == PassState::Inside {
            PASS_INTERVAL.min(self.interval)
        } else {
            self.interval
        };
        (iter - first).is_multiple_of(interval)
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
