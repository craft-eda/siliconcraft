//! The types of a buffer tree builder: terminals, buffer cells, the stage model and the input
//! and result of one flat net. Plain data and one trait; the timer side is in `sc-app`.

use std::sync::Arc;

use sc_api::diag::Diagnostic;
use sc_core::geom::Point;
use sc_core::id::{InstId, LibCellId, PinId};
use sc_steiner::SteinerKnobs;

use crate::plan::BufferPlan;
use crate::segment::Segments;

/// A sink of a stage: where the pin is and its input capacitance.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StageSink {
    /// Where the pin is.
    pub at: Point,
    /// The input capacitance in fF.
    pub cap_ff: f64,
}

/// The estimate of one stage.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StageEst {
    /// The load on the buffer output in fF: sink pins and wire.
    pub load_ff: f64,
    /// The delay of the buffer in ps.
    pub delay_ps: f64,
    /// The largest slew in ps at the buffer output and at the sinks.
    pub worst_slew_ps: f64,
}

/// The model of one stage: a buffer `cell` at `at` driving `sinks`, with an input slew of
/// `in_slew_ps`. `sc-app` implements it with the wire model of the timer.
pub trait StageModel: Sync {
    /// The estimate.
    ///
    /// # Errors
    /// What the timer reports (a pin without a location).
    fn estimate(
        &self,
        cell: LibCellId,
        at: Point,
        sinks: &[StageSink],
        in_slew_ps: f64,
    ) -> Result<StageEst, Diagnostic>;

    /// The estimate of the stage of the driver of the net: the cell `cell` (any cell) driving
    /// `sinks` from its output pin `out_pin` at `at`. The input slew is the model's own
    /// assumption. A cell with no arc to the pin gives a slew of 0.
    ///
    /// # Errors
    /// What the timer reports (a pin without a location).
    fn estimate_driver(
        &self,
        cell: LibCellId,
        out_pin: u16,
        at: Point,
        sinks: &[StageSink],
    ) -> Result<StageEst, Diagnostic>;

    /// The wire as `(kOhm, fF)` per database unit, for the Elmore delays of the dynamic
    /// program; `(0, 0)` for a lumped model.
    fn wire_rc(&self) -> (f64, f64);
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
    /// Every buffer input that becomes a terminal is made here.
    #[must_use]
    pub fn input_term(&self, src: Src, at: Point, q_ps: f64) -> Term {
        Term {
            src,
            at: self.in_at(at),
            cap_ff: self.in_cap_ff,
            fanout: self.in_fanout,
            max_trans: self.in_max_trans,
            q_ps,
            pts: None,
        }
    }
}

/// What a terminal is: a pin to move, or the input of a buffer of the plan.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Src {
    /// A pin of the design; it moves to the net of its cluster.
    Pin(PinId),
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
            }),
        }
    }
}

/// The required time of a pin with no constrained path, in ps.
pub const Q_FREE: f64 = 1.0e6;

/// The input of one segment.
#[derive(Clone, Debug, PartialEq)]
pub struct SegInput {
    /// The name of the module, for messages.
    pub module_name: String,
    /// The leaf sinks, parallel to `Segment::sinks`. The `src` is set by the builder.
    pub sinks: Vec<Term>,
    /// The load of each port of the segment, parallel to `Segment::ports`, for a port that
    /// leads nowhere in the design: `(cap_ff, fanout)`. Ports that lead to a segment are
    /// ignored.
    pub port_loads: Vec<(f64, f64)>,
    /// The place of each port of the segment that has a load in `port_loads` (a top-level
    /// output port), parallel to `Segment::ports`; `None` when it has none. Such a load is
    /// estimated at the entry of the segment when its place is not known.
    pub port_at: Vec<Option<Point>>,
    /// Where the signal enters the segment: the driver pin, the entry pin or the port.
    pub entry_at: Point,
    /// The one instance of the module, `None` for the top. A port can be punched on a module
    /// that has one.
    pub parent_inst: Option<InstId>,
    /// Per port of the segment, parallel to `Segment::ports`: whether it is a scalar output.
    pub port_out: Vec<bool>,
}

/// The limits of the driver of the flat net, `f64::INFINITY` for none.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DriverIn {
    /// The library cell of the driver.
    pub cell: LibCellId,
    /// The index of its output pin among the pins of the cell.
    pub out_pin: u16,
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
    /// `opt.buffer.punch`: fixed port boundaries beyond one stage get a new port.
    pub punch: bool,
    /// The most terminals of a level ordered along their Steiner tree; more are ordered along
    /// a Hilbert curve (`opt.buffer.curve_terms`).
    pub curve_terms: usize,
}

/// Everything the builder reads for one flat net.
pub struct NetInput<'a> {
    /// The name of the flat net, for messages.
    pub net_name: String,
    /// The segments.
    pub segs: &'a Segments,
    /// The input of each segment, by segment index.
    pub segments: Vec<SegInput>,
    /// The limits of the driver; `None` when it cannot move or has no cell (a top-level input
    /// port): the root is then served like any other segment.
    pub driver: Option<DriverIn>,
    /// The buffers that may be inserted, at least one.
    pub buffers: Vec<BufferCell>,
    /// The stage model.
    pub model: &'a dyn StageModel,
    /// The knobs.
    pub knobs: BuildKnobs,
}

/// What the builder made for a net.
#[derive(Clone, Debug, Default)]
pub struct NetBuild {
    /// The edit. Empty when nothing was built.
    pub plan: BufferPlan,
    /// The notes of the build: `OPT0016`, `OPT0017`, `OPT0018`, `OPT0024`, `OPT0031`.
    pub notes: Vec<Diagnostic>,
    /// The most levels of any segment.
    pub levels: u32,
    /// The load left on the driver side of the root segment in fF.
    pub root_load_ff: f64,
    /// Whether the net was given up (`OPT0024`): the plan is empty.
    pub given_up: bool,
    /// The work of the dynamic programs of the net: one unit per solution pair merged and per
    /// solution and buffer tried at a candidate.
    pub vg_work: u64,
    /// The candidate positions of the dynamic programs of the net.
    pub vg_candidates: u64,
}
