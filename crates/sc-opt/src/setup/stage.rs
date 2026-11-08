//! The input of the candidate generator: one stage of a path and what it needs to know.

use sc_buffer::{BufferCell, Sizes, StageModel, StageSink};
use sc_core::geom::Point;
use sc_core::id::{InstId, LibCellId, NetId};

/// What kind of stage this is. Only [`Class::Data`] gets candidates.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Class {
    /// The driver is a plain combinational cell on a data net.
    Data,
    /// The net or the driver belongs to the clock network (also an ideal or constant net).
    Clock,
    /// The driver is a sequential cell.
    Sequential,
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
    /// Its limits.
    pub limits: Limits,
    /// The smallest transition limit of its sinks in ps (`f64::INFINITY` for none).
    pub sink_trans_ps: f64,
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
    /// The only cells the driver may become (a repair buffer stays within the buffer list);
    /// `None` for any.
    pub restrict: Option<Vec<LibCellId>>,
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

/// The cell data of the library, as the caller reads it from the timer.
pub trait Cells: Sync {
    /// The data of `cell` as the driver of `stage`; `None` when the cell has no data (it is not
    /// proposed).
    fn data(&self, stage: &Stage, cell: LibCellId) -> Option<CellData>;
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
