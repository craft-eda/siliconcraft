//! The input and result of the tree builder for one flat net. Plain data; the terminals, the
//! buffer cells and the stage model are those of `sc-buffer`, the timer side is in `sc-app`.

use craft_api::diag::Diagnostic;
use craft_core::geom::Point;
use craft_core::id::InstId;
use sc_buffer::{BufferCell, BuildKnobs, DriverIn, StageModel, Term};

use crate::plan::BufferPlan;
use crate::segment::Segments;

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
    /// The module is a block (or a copy of one): its ports are fixed, so no port is punched.
    pub block: bool,
    /// Per port of the segment, parallel to `Segment::ports`: whether it is a scalar output.
    pub port_out: Vec<bool>,
    /// Per port of the segment, parallel to `Segment::ports`: the terminal of an output port of
    /// the top that has a place, a sink the tree serves like a pin (its port is bound to the
    /// net of its cluster). `None` for every other port, which stays on the net as a fixed load.
    pub port_terms: Vec<Option<Term>>,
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
    /// `select = stage`: the root of the net also has to be one stage of the largest buffer, besides
    /// meeting the limits of its driver.
    pub root_stage: bool,
    /// The driver stays on its net: a `-through` list of an exception names the net and it has
    /// more than one load, so a load that followed the driver to a new net would leave the
    /// exception (`OPT0302`).
    pub keep_driver: bool,
    /// A net that the step model of the remap prices as a tree (`opt.buffer.timing_trees`):
    /// the tree it gets is built for the required times of its sinks. `None` for any other net.
    pub crit: Option<CritNet>,
    /// The output port of the top that has the name and bit of the net of the root segment, for
    /// a net of one segment in the top with a cell pin as its driver: the port keeps that net, so
    /// when a buffer drives it the driver and the loads that stay move to the net of the buffer
    /// (`BufferPlan::swap_root_net`).
    pub keep_port: Option<craft_core::id::PortId>,
}

/// The tree of a net that the step model prices as an ideal buffer tree: the gain regime of
/// `sc_timing::delay::gain::TreeRegime`. Its root is held to the load at which that regime
/// starts, so the driver sees the load the model priced; at each level the sinks within one
/// cluster-buffer delay of the most critical one stay on the input net, near the root
/// (\[@singh90\], the critical-sink isolation of \[@alpert07\]); each cluster of the others
/// takes the buffer of least area within the limits, and its input the required time of its
/// stage. The required times are the late slacks of the sinks (`Term::q_ps`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CritNet {
    /// The load in fF on the driver above which the step model prices the net as a tree.
    pub root_cap_ff: f64,
    /// The critical sinks stay on the input net of each level.
    pub hold_out: bool,
    /// The most fanout load of the driver and of each buffer of the tree
    /// (`opt.buffer.gain_fanout`, under the share of a limit like every fanout limit);
    /// infinite for a net of `opt.buffer.timing_trees`, which has none of its own.
    pub max_fanout: f64,
    /// A level keeps the most critical terminals on its input net, as many as leave it within
    /// its limits with the buffer inputs of the others (`opt.buffer.gain_trees`); off for a
    /// net of `opt.buffer.timing_trees`, which keeps the sinks within a band of the most
    /// critical one.
    pub fill: bool,
}

/// What the builder made for a net.
#[derive(Clone, Debug, Default)]
pub struct NetBuild {
    /// The edit. Empty when nothing was built.
    pub plan: BufferPlan,
    /// The notes of the build: `OPT0016`, `OPT0045`, `OPT0017`, `OPT0018`, `OPT0024`, `OPT0031`,
    /// `OPT0301`.
    pub notes: Vec<Diagnostic>,
    /// The most levels of any segment.
    pub levels: u32,
    /// The load left on the driver side of the root segment in fF.
    pub root_load_ff: f64,
    /// The bound the root exceeds when its tree stopped with a load that meets every limit of the
    /// driver but is above the one stage of the largest buffer that `select = stage` asks
    /// (`NetInput::root_stage`): no design rule is broken (`OPT0300`, counted by the caller).
    pub root_over: Option<sc_buffer::cluster::Over>,
    /// A buffer in front of the ports of the net was left out for [`NetInput::keep_driver`].
    pub driver_kept: bool,
    /// The work of the dynamic programs of the net: one unit per solution pair merged and per
    /// solution and buffer tried at a candidate.
    pub vg_work: u64,
    /// The candidate positions of the dynamic programs of the net.
    pub vg_candidates: u64,
    /// The leaf sinks of the net, and those of them no required time reaches
    /// (`sc_buffer::Term::timed`).
    pub sinks: u64,
    pub untimed_sinks: u64,
    /// The fanout bound of a cluster of untimed terminals (`Cx::fanout_limit_of` before the
    /// share), and whether it is the built-in bound of the trees (no limit from the largest buffer
    /// or `opt.max_fanout`).
    pub untimed_fanout: (f64, bool),
    /// The block module whose port a punch would have added: the net stopped at the block
    /// (`OPT0156`, counted by the caller).
    pub block_stop: Option<String>,
}
