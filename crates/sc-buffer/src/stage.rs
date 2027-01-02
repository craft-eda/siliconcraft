//! The plain data of a buffer tree builder: terminals, buffer cells, the knobs, the limits of a
//! driver and the stage model. Plain data and one trait; the timer side is `StageCalc` in
//! `sc-timing`.

use std::sync::Arc;

use craft_api::diag::Diagnostic;
use craft_core::geom::Point;
use craft_core::id::{LibCellId, PinId, PortId};
use sc_steiner::SteinerKnobs;

/// A sink of a stage: where the pin is and its input capacitance.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StageSink {
    /// Where the pin is.
    pub at: Point,
    /// The input capacitance in fF. With `pin` the model reads the capacitance of each edge from
    /// the library and this is the larger of them.
    pub cap_ff: f64,
    /// The library cell and pin of the sink, when it is a cell pin: the model reads the
    /// thresholds of the pin (the slew at the sink is measured between them) and its
    /// capacitance per edge there; a caller that changes `cap_ff` sets it to `None`. `None` for a
    /// port or a sink with no cell: the thresholds of
    /// the driver and `cap_ff` for both edges.
    pub pin: Option<(LibCellId, u16)>,
}

/// The estimate of one stage: the maxima of its [`StageDetail`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StageEst {
    /// The load on the buffer output in fF, the larger edge: sink pins and wire.
    pub load_ff: f64,
    /// The delay of the buffer in ps, the larger edge and the worst arc.
    pub delay_ps: f64,
    /// The largest slew in ps at the buffer output and at the sinks, over both edges.
    pub worst_slew_ps: f64,
}

/// One sink of a stage: the wire delay from the output of the stage to the sink and the slew
/// at the sink.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SinkWire {
    /// The wire delay in ps.
    pub delay_ps: f64,
    /// The slew at the sink in ps.
    pub slew_ps: f64,
}

/// The detail of one stage, per edge of the output (index 0 rise, 1 fall). A value of an edge
/// that no arc of the cell has a table for is NaN. Each value is the worst over the arcs of
/// the cell to the output (one for a buffer).
#[derive(Clone, Debug, PartialEq)]
pub struct StageDetail {
    /// The load on the output in fF: sink pins and wire.
    pub load_ff: [f64; 2],
    /// The delay of the cell in ps at the load.
    pub delay_ps: [f64; 2],
    /// The slew at the output in ps.
    pub out_slew_ps: [f64; 2],
    /// Per edge, per sink in the order of the sinks of the stage: the wire delay and the slew
    /// at the sink.
    pub sink: [Vec<SinkWire>; 2],
}

impl StageDetail {
    /// A stage with the same values on both edges and no wire: the load `load_ff`, the delay
    /// `delay_ps`, and the slew `slew_ps` at the output and at each of `sinks` sinks. For a
    /// model that has neither edges nor a wire.
    #[must_use]
    pub fn uniform(load_ff: f64, delay_ps: f64, slew_ps: f64, sinks: usize) -> StageDetail {
        let s = vec![
            SinkWire {
                delay_ps: 0.0,
                slew_ps,
            };
            sinks
        ];
        StageDetail {
            load_ff: [load_ff; 2],
            delay_ps: [delay_ps; 2],
            out_slew_ps: [slew_ps; 2],
            sink: [s.clone(), s],
        }
    }

    /// The estimate: the larger load of the two edges, the largest delay, and the largest slew
    /// at the output and at the sinks. A NaN value counts for nothing (`f64::max` keeps the
    /// other operand), so a stage without any arc gives a delay and a slew of 0.
    #[must_use]
    pub fn est(&self) -> StageEst {
        let mut e = StageEst {
            load_ff: 0.0,
            delay_ps: 0.0,
            worst_slew_ps: 0.0,
        };
        for i in 0..2 {
            e.load_ff = e.load_ff.max(self.load_ff[i]);
            e.delay_ps = e.delay_ps.max(self.delay_ps[i]);
            e.worst_slew_ps = e.worst_slew_ps.max(self.out_slew_ps[i]);
            for s in &self.sink[i] {
                e.worst_slew_ps = e.worst_slew_ps.max(s.slew_ps);
            }
        }
        e
    }

    /// The estimate of a stage timed on the early side: as [`StageDetail::est`], but the delay is
    /// that of the smaller edge (NaN when neither edge has one), the one a delay added to an early
    /// path can count on.
    #[must_use]
    pub fn est_early(&self) -> StageEst {
        let mut e = self.est();
        e.delay_ps = self
            .delay_ps
            .iter()
            .copied()
            .filter(|d| !d.is_nan())
            .reduce(f64::min)
            .unwrap_or(f64::NAN);
        e
    }

    /// Per sink, in `out`: the larger wire delay and the larger slew of the two edges (0 for a
    /// sink with no value on either edge).
    pub fn worst_sinks(&self, out: &mut Vec<SinkWire>) {
        out.clear();
        out.extend(
            self.sink[0]
                .iter()
                .zip(&self.sink[1])
                .map(|(r, f)| SinkWire {
                    delay_ps: 0.0_f64.max(r.delay_ps).max(f.delay_ps),
                    slew_ps: 0.0_f64.max(r.slew_ps).max(f.slew_ps),
                }),
        );
    }
}

/// The driver handle of a stage for which the model has no handle (a clock driver of clock
/// tree synthesis, a test): the model takes its own input slew assumption.
pub const NO_DRIVER: u32 = u32::MAX;

/// The wire of a stage made once by [`StageModel::stage_wire`], opaque to the caller.
pub type WireHandle = Box<dyn std::any::Any + Send + Sync>;

/// The model of one stage: a buffer `cell` at `at` driving `sinks`, with an input slew of
/// `in_slew_ps`. `sc-timing` implements it with the delay calculation and the wire model of
/// the timer (`StageCalc`). The estimates are the maxima of the detail
/// ([`StageDetail::est`]); a model implements the detail only.
pub trait StageModel: Sync {
    /// The detail of the stage.
    ///
    /// # Errors
    /// What the timer reports (a pin without a location).
    fn stage_detail(
        &self,
        cell: LibCellId,
        at: Point,
        sinks: &[StageSink],
        in_slew_ps: f64,
    ) -> Result<StageDetail, Diagnostic>;

    /// [`StageModel::stage_detail`] with the slew of each input edge (0 rise, 1 fall; NaN for an
    /// edge that does not reach the pin). A model that has one slew only takes the larger.
    ///
    /// # Errors
    /// What the timer reports (a pin without a location).
    fn stage_detail_edges(
        &self,
        cell: LibCellId,
        at: Point,
        sinks: &[StageSink],
        in_slew_ps: [f64; 2],
    ) -> Result<StageDetail, Diagnostic> {
        self.stage_detail(cell, at, sinks, in_slew_ps[0].max(in_slew_ps[1]))
    }

    /// The detail of the stage of any cell `cell` driving `sinks` from its output pin `to` at
    /// `at` through its arcs from input pin `from`, at the slew of each input edge (0 rise, 1
    /// fall; NaN for an edge that does not reach the pin). A model that cannot take the slews
    /// gives [`StageModel::driver_stage_detail`] with no driver handle (the default).
    ///
    /// # Errors
    /// What the timer reports (a pin without a location).
    fn arc_stage_detail_edges(
        &self,
        cell: LibCellId,
        _from: u16,
        to: u16,
        at: Point,
        sinks: &[StageSink],
        _in_slew_ps: [f64; 2],
    ) -> Result<StageDetail, Diagnostic> {
        self.driver_stage_detail(cell, to, NO_DRIVER, at, sinks)
    }

    /// The detail of the stage of an ideal source (a clock port: no delay, no resistance, the
    /// slew of each edge `in_slew_ps` at its output) driving `sinks` from `at`; `None` for a
    /// model that has no ideal source (the default).
    ///
    /// # Errors
    /// What the timer reports (a pin without a location).
    fn ideal_stage_detail(
        &self,
        _at: Point,
        _sinks: &[StageSink],
        _in_slew_ps: [f64; 2],
    ) -> Result<Option<StageDetail>, Diagnostic> {
        Ok(None)
    }

    /// The wire of a stage whose driver output is at `at` and whose sinks are `sinks`, made once
    /// for several calls of [`StageModel::stage_detail_on`]; `None` for a model that has no
    /// wire to share (the default).
    ///
    /// # Errors
    /// What the timer reports (a pin without a location).
    fn stage_wire(
        &self,
        _at: Point,
        _sinks: &[StageSink],
    ) -> Result<Option<WireHandle>, Diagnostic> {
        Ok(None)
    }

    /// [`StageModel::stage_detail`] on a wire made by [`StageModel::stage_wire`] for the same
    /// sinks with its driver at `wire_at`. For `at == wire_at` the numbers are those of
    /// `stage_detail`. For another `at` (another size of buffer at the same candidate, whose
    /// output pin lies a few microns off) the wire is the tree of `wire_at` with a series
    /// segment for the offset: a ranking approximation, not the tree of the model for `at`, so
    /// a result that is kept is judged by `stage_detail`. Without a wire the same as
    /// `stage_detail`.
    ///
    /// # Errors
    /// What the timer reports (a pin without a location).
    fn stage_detail_on(
        &self,
        _wire: Option<&WireHandle>,
        _wire_at: Point,
        cell: LibCellId,
        at: Point,
        sinks: &[StageSink],
        in_slew_ps: f64,
    ) -> Result<StageDetail, Diagnostic> {
        self.stage_detail(cell, at, sinks, in_slew_ps)
    }

    /// The estimate of the stage by the full rule of the model, for a model whose
    /// [`StageModel::stage_detail_on`] is a ranking: the caller reads it where the ranking puts a
    /// stage over a limit, so that a limit is decided by the full rule and the ranking only
    /// orders the stages. `None` for a model that has no ranking (the default): its
    /// `stage_detail_on` is the full rule already.
    ///
    /// # Errors
    /// What the timer reports (a pin without a location).
    fn stage_exact_est(
        &self,
        _cell: LibCellId,
        _at: Point,
        _sinks: &[StageSink],
        _in_slew_ps: f64,
    ) -> Result<Option<StageEst>, Diagnostic> {
        Ok(None)
    }

    /// For a model with [`StageModel::stage_exact_est`]: the factor over a limit (the larger of
    /// the load and the slew over its limit) from which the ranking is taken as final, so that
    /// the full rule is not asked for a stage that the ranking puts far over. A calibrated
    /// bound, not a proof: the closed-form rule over-estimates the slew, and no stage that the
    /// full rule lets pass was seen above it. Infinite (the default): the full rule decides
    /// every stage over a limit.
    fn rank_over_estimate(&self) -> f64 {
        f64::INFINITY
    }

    /// The detail of the stage of the driver of the net: the cell `cell` (any cell) driving
    /// `sinks` from its output pin `out_pin` at `at`. `driver` is the model's handle of the
    /// driver pin ([`DriverIn::pin`]), from which the model takes the input slews.
    ///
    /// # Errors
    /// What the timer reports (a pin without a location).
    fn driver_stage_detail(
        &self,
        cell: LibCellId,
        out_pin: u16,
        driver: u32,
        at: Point,
        sinks: &[StageSink],
    ) -> Result<StageDetail, Diagnostic>;

    /// The stage of the driver as [`StageModel::driver_stage_detail`], read through one input
    /// pin: only the arcs from `from_pin` count (the arc of the path), and the input slew of
    /// each input edge is `in_slew_ps[edge]` when that is not NaN (the slew the stage in front
    /// of the pin would give), else the one the model has for the pin. A model with no arcs per
    /// pin ignores both and gives the stage of `driver_stage_detail`.
    ///
    /// # Errors
    /// As [`StageModel::driver_stage_detail`].
    #[allow(
        clippy::too_many_arguments,
        reason = "the stage and the pin it is read through"
    )]
    fn driver_arc_detail(
        &self,
        cell: LibCellId,
        out_pin: u16,
        driver: u32,
        at: Point,
        sinks: &[StageSink],
        _from_pin: u16,
        _in_slew_ps: [f64; 2],
    ) -> Result<StageDetail, Diagnostic> {
        self.driver_stage_detail(cell, out_pin, driver, at, sinks)
    }

    /// The detail of the stage of a top-level input port `port` (the model's handle of the port)
    /// driving `sinks` from `at`, with the drive the design-rule check gives the port; `None`
    /// for a model that has no ports, or a port that is no vertex of its graph. The root of a
    /// tree of stages that is a port is timed by this (`tree::evaluate`).
    ///
    /// # Errors
    /// What the timer reports (a pin without a location).
    fn port_stage_detail(
        &self,
        _port: u32,
        _at: Point,
        _sinks: &[StageSink],
    ) -> Result<Option<StageDetail>, Diagnostic> {
        Ok(None)
    }

    /// The delay of the cell through each input pin to `out_pin`, per output edge, at the load
    /// of the stage of [`StageModel::driver_stage_detail`] and the input slew of that pin: the
    /// pin index and the delay in ps (the worst over the arcs of the pin, NaN for an edge without
    /// a table). Empty for a model that has no arcs per pin. With `trade = Some((a, b))` the
    /// arc of pin `a` is read at the input slew of pin `b` and the arc of `b` at that of `a`: the
    /// delays after the two pins trade their nets.
    ///
    /// # Errors
    /// As [`StageModel::driver_stage_detail`].
    fn driver_pin_delays(
        &self,
        _cell: LibCellId,
        _out_pin: u16,
        _driver: u32,
        _at: Point,
        _sinks: &[StageSink],
        _trade: Option<(u16, u16)>,
    ) -> Result<Vec<(u16, [f64; 2])>, Diagnostic> {
        Ok(Vec::new())
    }

    /// The wire as `(kOhm, fF)` per database unit, for the Elmore delays of the dynamic
    /// program; `(0, 0)` for a lumped model.
    fn wire_rc(&self) -> (f64, f64);

    /// The wire for a net of Steiner length `length_dbu` database units and `sinks` sinks: a
    /// model whose wire depends on the length or the sink count of the net gives that net's
    /// rate. The default is the flat [`StageModel::wire_rc`].
    fn wire_rc_at(&self, _length_dbu: i64, _sinks: usize) -> (f64, f64) {
        self.wire_rc()
    }

    /// A lower bound `r >= 0` of the slope of the delay of `cell` over its load, such that for
    /// every load `l` the delay of the stage is at least `r * l` and the load of a stage is at
    /// least the sum of the pin capacitances on it: the smallest `dDelay/dLoad` over every
    /// adjacent pair of load indices, every slew index and both edges of its tables, a negative
    /// slope counting as 0. `Some` only for a model with no wire (`wire_rc() == (0, 0)`) whose
    /// stage delay is a plain table lookup; `None` for every other model, which switches the
    /// preslack prune of the recover mode off (`vg::Recover::r_min_of`).
    fn min_load_slope(&self, _cell: LibCellId) -> Option<f64> {
        None
    }

    /// The points of the load axis of the delay tables of the buffer arc of `cell` (a
    /// combinational arc), in fF, ascending and without repeats; empty for a model without
    /// such tables. The delay-pruned buffer list reads them (`choose::fast_buffers`).
    fn load_axis(&self, _cell: LibCellId) -> Vec<f64> {
        Vec::new()
    }

    /// The estimate: [`StageDetail::est`] of [`StageModel::stage_detail`].
    ///
    /// # Errors
    /// As [`StageModel::stage_detail`].
    fn estimate(
        &self,
        cell: LibCellId,
        at: Point,
        sinks: &[StageSink],
        in_slew_ps: f64,
    ) -> Result<StageEst, Diagnostic> {
        Ok(self.stage_detail(cell, at, sinks, in_slew_ps)?.est())
    }

    /// The estimate of the stage of the driver: [`StageDetail::est`] of
    /// [`StageModel::driver_stage_detail`].
    ///
    /// # Errors
    /// As [`StageModel::driver_stage_detail`].
    fn estimate_driver(
        &self,
        cell: LibCellId,
        out_pin: u16,
        driver: u32,
        at: Point,
        sinks: &[StageSink],
    ) -> Result<StageEst, Diagnostic> {
        Ok(self
            .driver_stage_detail(cell, out_pin, driver, at, sinks)?
            .est())
    }
}

/// A buffer the builder may insert, with the limits of its pins resolved for the net (the
/// Liberty limit of the pin under the SDC limits that apply to every driver of the net). A
/// missing limit is `f64::INFINITY`.
#[derive(Clone, Debug, PartialEq)]
pub struct BufferCell {
    /// The library cell.
    pub cell: LibCellId,
    /// The name, for messages.
    pub name: String,
    /// The area in um^2.
    pub area_um2: f64,
    /// The input capacitance in fF.
    pub in_cap_ff: f64,
    /// The `fanout_load` of the input pin (1 when the library gives none).
    pub in_fanout: f64,
    /// The transition limit of the input pin in ps.
    pub in_max_trans: f64,
    /// The capacitance limit of the output pin in fF.
    pub out_max_cap: f64,
    /// The fanout limit of the output pin in `fanout_load` units.
    pub out_max_fanout: f64,
    /// The transition limit of the output pin in ps.
    pub out_max_trans: f64,
    /// Where the input pin is from the place of the cell (its origin, orientation N), in
    /// database units: a new buffer is placed with its origin at its place, and the timer puts
    /// each pin at the centre of its shapes.
    pub in_off: Point,
    /// Where the output pin is from the place of the cell, as `in_off`.
    pub out_off: Point,
    /// The width of the cell in placement sites: its cost in the recover mode of the dynamic
    /// program. 0 where the caller does not use that mode.
    pub width_sites: u32,
}

fn shift(at: Point, off: Point) -> Point {
    Point {
        x: at.x.saturating_add(off.x),
        y: at.y.saturating_add(off.y),
    }
}

impl BufferCell {
    /// The place of the input pin of the cell placed at `at`.
    #[must_use]
    pub fn in_at(&self, at: Point) -> Point {
        shift(at, self.in_off)
    }

    /// The place of the output pin of the cell placed at `at`: where its stage starts.
    #[must_use]
    pub fn out_at(&self, at: Point) -> Point {
        shift(at, self.out_off)
    }

    /// The terminal of the input pin of the cell placed at `at`: at its pin, with the
    /// capacitance, fanout load and transition limit of the pin and the required time `q_ps`.
    /// Every buffer input that becomes a terminal is made here. It is timed; a caller that knows
    /// that no sink behind the buffer has a required time clears [`Term::timed`].
    #[must_use]
    pub fn input_term(&self, src: Src, at: Point, q_ps: f64) -> Term {
        Term {
            src,
            at: self.in_at(at),
            cap_ff: self.in_cap_ff,
            fanout: self.in_fanout,
            max_trans: self.in_max_trans,
            q_ps,
            timed: true,
            pts: None,
        }
    }
}

/// What a terminal is: a pin to move, or the input of a buffer of the plan.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Src {
    /// A pin of the design; it moves to the net of its cluster.
    Pin(PinId),
    /// An output port of the top module; it is bound to the net of its cluster, which is a net
    /// of its own when a buffer drives it.
    Port(PortId),
    /// The input of the buffer `j` of the plan; its input net is set when the cluster is known.
    Buf(u32),
    /// A load in the parent module behind a punched port: nothing moves for it here.
    Outer,
}

/// A terminal of a segment: a load the tree serves.
#[derive(Clone, Debug, PartialEq)]
pub struct Term {
    /// What it is.
    pub src: Src,
    /// Where it is.
    pub at: Point,
    /// Its input capacitance in fF.
    pub cap_ff: f64,
    /// Its fanout load.
    pub fanout: f64,
    /// The transition limit of the pin in ps (`f64::INFINITY` for none).
    pub max_trans: f64,
    /// The required time of the pin in ps, relative to the driver: the slack of the pin in
    /// mode `full`, else 0 (and `opt.buffer.mode` other than `full` ignores it). A pin with
    /// no constrained path has [`Q_FREE`].
    pub q_ps: f64,
    /// Whether a required time of the timer reaches the terminal: a pin with a constrained path
    /// (setup or hold), or a buffer input with such a pin behind it. A level sizes a cluster
    /// with a timed member by the gain and the limits, one with no timed member by the limits
    /// alone ([`crate::cluster::Cx::cap_limit_of`]). `true` where a caller does not know.
    pub timed: bool,
    /// The pins the terminal stands for, at their own places, when it is the pin of a child
    /// segment: what that segment leaves on its input net. `None` for a pin or a buffer input,
    /// which is itself at `at`. The stage estimates use these places; ordering and centroids
    /// use `at`. Shared, so a copy of the terminal does not copy the pins.
    pub pts: Option<Arc<[StageSink]>>,
}

impl Term {
    /// Appends the sinks this terminal puts on a stage: its pins at their places.
    pub fn sinks_into(&self, out: &mut Vec<StageSink>) {
        match &self.pts {
            Some(p) => out.extend_from_slice(p),
            None => out.push(StageSink {
                at: self.at,
                cap_ff: self.cap_ff,
                pin: None,
            }),
        }
    }
}

/// The required time of a pin with no constrained path, in ps.
pub const Q_FREE: f64 = 1.0e6;

/// The limits of the driver of the flat net, `f64::INFINITY` for none.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DriverIn {
    /// The library cell of the driver.
    pub cell: LibCellId,
    /// The index of its output pin among the pins of the cell.
    pub out_pin: u16,
    /// The model's handle of the driver pin, passed back to [`StageModel::estimate_driver`]:
    /// the timer's vertex of the pin, whose instance gives the input slews.
    pub pin: u32,
    /// The transition limit of the output pin in ps.
    pub max_trans: f64,
    /// The capacitance limit in fF.
    pub max_cap: f64,
    /// The fanout limit in `fanout_load` units.
    pub max_fanout: f64,
}

/// The knobs of the builder.
#[derive(Clone, Copy, Debug)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "independent switches of the builder"
)]
pub struct BuildKnobs {
    /// The share of a limit that a built stage may use (`opt.buffer.limit_share`).
    pub share: f64,
    /// The largest load per input capacitance of a stage (`opt.fanout_gain`).
    pub gain: f64,
    /// An extra fanout limit (`opt.max_fanout`), `f64::INFINITY` for none.
    pub max_fanout: f64,
    /// Logical topology: every position is the driver's, the loads are lumped.
    pub logical: bool,
    /// The tree builder parameters of the order of the terminals.
    pub steiner: SteinerKnobs,
    /// Mode `full`: the required times count (`opt.buffer.mode`).
    pub full: bool,
    /// Sinks with a required time in ps below this are critical, in mode `full`
    /// (`opt.critical_slack`).
    pub critical_slack: f64,
    /// `opt.buffer.builder = vg`.
    pub vg: bool,
    /// The most sinks of a net that the dynamic program takes (`opt.buffer.dp_sinks`).
    pub dp_sinks: usize,
    /// The step between candidates in database units (`opt.buffer.dp_step_um`), 0 when the
    /// timer has no wire model (no repeaters, no dynamic program).
    pub step_dbu: i64,
    /// Candidate positions are the critical length of the buffers (`vg::critical_len`) over this
    /// number apart, at least `step_dbu` (`opt.buffer.dp_segments`); 0 keeps `step_dbu` alone.
    pub segments: i64,
    /// `opt.buffer.punch`: fixed port boundaries beyond one stage get a new port.
    pub punch: bool,
    /// The most terminals of a level ordered along their Steiner tree; more are ordered along
    /// a Hilbert curve (`opt.buffer.curve_terms`).
    pub curve_terms: usize,
}
