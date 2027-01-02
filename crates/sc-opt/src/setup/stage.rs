//! The input of the candidate generator: one stage of a path and what it needs to know.

use craft_api::diag::Diagnostic;
use craft_core::geom::Point;
use craft_core::id::{InstId, LibCellId, NetId, PortId};
use sc_buffer::{BufferCell, Sizes, StageDetail, StageModel, StageSink};

/// What kind of stage this is. Only [`Class::Data`] gets candidates.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Class {
    /// The driver is a plain combinational cell on a data net.
    Data,
    /// The net or the driver belongs to the clock network (also an ideal or constant net).
    Clock,
    /// The driver is a fixed cell.
    Fixed,
    /// The driver is a port.
    Port,
}

/// A load pin of the net of a stage.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Sink {
    /// Where the pin is.
    pub at: Point,
    /// The input capacitance in fF.
    pub cap_ff: f64,
    /// The `fanout_load` of the pin.
    pub fanout: f64,
    /// The worst setup slack through the pin in ps.
    pub slack_ps: f64,
    /// The library cell and pin of the sink, when it is a cell pin: the model reads its
    /// thresholds and its capacitance per edge ([`StageSink::pin`]).
    pub pin: Option<(LibCellId, u16)>,
}

/// The limits of a driver pin, `f64::INFINITY` for none.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Limits {
    /// The capacitance limit in fF.
    pub max_cap_ff: f64,
    /// The transition limit in ps.
    pub max_trans_ps: f64,
    /// The fanout limit in `fanout_load` units.
    pub max_fanout: f64,
}

impl Limits {
    /// No limit.
    pub const NONE: Limits = Limits {
        max_cap_ff: f64::INFINITY,
        max_trans_ps: f64::INFINITY,
        max_fanout: f64::INFINITY,
    };
}

/// The stage that feeds the path pin of the driver: its delay changes with the input
/// capacitance of the resized cell.
#[derive(Clone, Debug, PartialEq)]
pub struct FanIn {
    /// The input port that drives the net, when it is not a cell: `cell` and `out_pin` are then
    /// unused, the stage is read with [`Cells::port_detail`].
    pub port: Option<PortId>,
    /// The cell of its driver.
    pub cell: LibCellId,
    /// Its output pin.
    pub out_pin: u16,
    /// The model's handle of its driver pin.
    pub driver: u32,
    /// Where its output pin is.
    pub at: Point,
    /// Its load pins.
    pub sinks: Vec<StageSink>,
    /// The index in `sinks` of the path pin of the stage's driver.
    pub pin: usize,
    /// The other input pins of the stage's driver on this net: the index in `sinks` and the
    /// index of the input pin among the pins of the cell.
    pub ties: Vec<(usize, u16)>,
    /// Its limits.
    pub limits: Limits,
    /// The smallest transition limit of its sinks in ps (`f64::INFINITY` for none).
    pub sink_trans_ps: f64,
    /// The edge (0 rise, 1 fall) its output has on the path, which is the edge at the path pin
    /// of the stage's driver; `None` for the worse of the two.
    pub edge: Option<usize>,
    /// The worst setup slack in ps through each of `sinks` (`f64::INFINITY` for none); empty when
    /// the caller does not know them. A larger input pin of the stage's driver slows the other
    /// sinks of this net, and the gain of a move counts what they lose.
    pub slack_ps: Vec<f64>,
    /// The graph vertex of each of `sinks`, parallel to it; empty when the caller does not know
    /// them.
    pub sink_vertex: Vec<u32>,
}

/// The stage behind the path sink: the cell the path enters there and leaves through its output
/// pin. A change of the slew at the path sink changes the delay of the arc of the path pin of
/// that cell, which the gain of a move on the stage in front counts.
#[derive(Clone, Debug, PartialEq)]
pub struct Next {
    /// Its cell.
    pub cell: LibCellId,
    /// Its output pin.
    pub out_pin: u16,
    /// The model's handle of its driver pin.
    pub driver: u32,
    /// Where its output pin is.
    pub at: Point,
    /// Its load pins.
    pub sinks: Vec<StageSink>,
    /// The input pin of the cell that the path enters (the arc that is read).
    pub in_pin: u16,
    /// The index in `sinks` of the pin the path goes on to.
    pub crit: usize,
    /// The edge (0 rise, 1 fall) of its output pin on the path; `None` for the worse of the two.
    pub edge: Option<usize>,
}

/// The stage that feeds a side input of the driver: an input pin that is not on the path. A
/// resize changes the capacitance of that pin too, which the stage in front of it carries. Pins
/// of the driver on the same net are one side.
#[derive(Clone, Debug, PartialEq)]
pub struct Side {
    /// The input port that drives the net, when it is not a cell: `cell` and `out_pin` are then
    /// unused ([`FanIn::port`]).
    pub port: Option<PortId>,
    /// The cell of the driver of the net.
    pub cell: LibCellId,
    /// Its output pin.
    pub out_pin: u16,
    /// The model's handle of its driver pin (one per net).
    pub driver: u32,
    /// Where its output pin is.
    pub at: Point,
    /// Its load pins.
    pub sinks: Vec<StageSink>,
    /// The pins of the driver of the stage on this net: the index in `sinks` and the index of
    /// the input pin among the pins of the cell.
    pub pins: Vec<(usize, u16)>,
    /// Its limits.
    pub limits: Limits,
    /// The smallest transition limit of its sinks in ps (`f64::INFINITY` for none).
    pub sink_trans_ps: f64,
    /// The worst setup slack in ps through each of `sinks` (`f64::INFINITY` for none); empty when
    /// the caller does not know them ([`FanIn::slack_ps`]).
    pub slack_ps: Vec<f64>,
}

/// One stage of a path: the driver instance and its net.
#[derive(Clone, Debug, PartialEq)]
pub struct Stage {
    /// The index of the stage, echoed in its candidates (dense, from the caller).
    pub id: u32,
    /// The kind of the stage.
    pub class: Class,
    /// The driver instance.
    pub inst: InstId,
    /// Its cell.
    pub cell: LibCellId,
    /// The output pin of the stage.
    pub out_pin: u16,
    /// The input pin of the cell that the path enters.
    pub in_pin: u16,
    /// The model's handle of the driver pin ([`StageModel::driver_stage_detail`]).
    pub driver: u32,
    /// Where the output pin is with the current cell.
    pub at: Point,
    /// The net the driver drives.
    pub net: NetId,
    /// The nets on the input pins of the driver.
    pub in_nets: Vec<NetId>,
    /// The load pins, in the order of the net.
    pub sinks: Vec<Sink>,
    /// The index in `sinks` of the pin on the path.
    pub crit: usize,
    /// The slack of the path in ps.
    pub slack_ps: f64,
    /// The smallest transition limit of the sinks in ps (`f64::INFINITY` for none).
    pub sink_trans_ps: f64,
    /// The stage in front of the path pin, if it has a cell.
    pub fanin: Option<FanIn>,
    /// The stages in front of the other input pins of the driver that have a cell, one per net
    /// and not the net of the path pin.
    pub sides: Vec<Side>,
    /// The stage behind the path sink, if the path goes on through a cell.
    pub next: Option<Next>,
    /// The edge (0 rise, 1 fall) of the output pin on the path; `None` for the worse of the two.
    pub edge: Option<usize>,
    /// The only cells the driver may become (a repair buffer stays within the buffer list);
    /// `None` for any.
    pub restrict: Option<Vec<LibCellId>>,
    /// The data pin of a sequential driver (the pin index in its cell): a larger cell changes the
    /// setup time at it and the delay of the stage in front of it, which is the entry of
    /// [`Stage::sides`] that has the pin. The pin is an endpoint of its own (its slack is the one
    /// of that entry), not on the path that leaves the driver. `None` for a combinational driver.
    pub setup_pin: Option<u16>,
}

/// What the generator needs to know of a cell used in a stage.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CellData {
    /// The area in um^2.
    pub area_um2: f64,
    /// The input capacitance in fF of the path pin of the stage (`Stage::in_pin`).
    pub in_cap_ff: f64,
    /// The transition limit of that pin in ps (`f64::INFINITY` for none).
    pub in_max_trans_ps: f64,
    /// Where the output pin is when the cell replaces the driver in place.
    pub out_at: Point,
    /// The limits of the output pin.
    pub limits: Limits,
}

/// An input net of a stage whose driver is not the stage's.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NetRef {
    /// The net in front of the path pin ([`Stage::fanin`]).
    Path,
    /// The net of side `i` of [`Stage::sides`].
    Side(usize),
}

/// An input pin of a cell as a load on a net.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PinData {
    /// The input capacitance in fF.
    pub cap_ff: f64,
    /// The transition limit of the pin in ps (`f64::INFINITY` for none).
    pub max_trans_ps: f64,
}

/// The cell data of the library, as the caller reads it from the timer.
pub trait Cells: Sync {
    /// The data of `cell` as the driver of `stage`; `None` when the cell has no data (it is not
    /// proposed).
    fn data(&self, stage: &Stage, cell: LibCellId) -> Option<CellData>;
    /// Input pin `pin` (an index among the pins of the cell) of `cell` as a load on `net` of
    /// `stage`, with the transition limit that the net's limits give it; `None` when the cell
    /// has no such pin (a driver that gets it is not proposed).
    fn pin_data(&self, stage: &Stage, net: NetRef, cell: LibCellId, pin: u16) -> Option<PinData>;
    /// The setup time of the data pin of a sequential `stage` at the data slew `d_slew_now` that
    /// the driver has, less that of `to` at the data slew `d_slew_new` the net in front of the pin
    /// has with the pin of `to`, in ps (a positive value is a gain); `None` when there is none to
    /// read. Only asked for a stage with a [`Stage::setup_pin`].
    fn setup_gain_ps(
        &self,
        _stage: &Stage,
        _to: LibCellId,
        _d_slew_now: f64,
        _d_slew_new: f64,
    ) -> Option<f64> {
        None
    }
    /// The stage of an input port that drives `sinks` from `at`, as the check computes it: its
    /// delay is that of the driving cell of the port, 0 without one, and the wire delays and
    /// slews are the timer's; `None` when the port is not in the timing graph.
    ///
    /// # Errors
    /// What the timer reports.
    fn port_detail(
        &self,
        port: PortId,
        at: Point,
        sinks: &[StageSink],
    ) -> Result<Option<StageDetail>, Diagnostic>;
}

/// The parts every stage shares.
pub struct Env<'a> {
    /// The stage model.
    pub model: &'a dyn StageModel,
    /// The sizes of a cell.
    pub sizes: &'a Sizes,
    /// The cell data.
    pub cells: &'a dyn Cells,
    /// The buffers a split may use, in the order of the buffer list.
    pub buffers: &'a [BufferCell],
    /// The share of the design-rule limits a candidate may use (`opt.buffer.limit_share`).
    pub limit_share: f64,
    /// A sink is non-critical when its slack is above the path slack plus this, in ps.
    pub split_margin_ps: f64,
    /// The area of one site in um^2 (the unit of the area change); finite and positive.
    pub site_um2: f64,
}
