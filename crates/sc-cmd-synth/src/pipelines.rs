//! The pipelines of the commands of this crate: the passes each command runs, in order.
//!
//! The registry checks each one against the command (`Registry::finish`): knobs, codes, phases,
//! parts written, options, check knob and facts.

use sc_api::command::Command as _;
use sc_pass::HostedPipeline;

use sc_cmd_timing::{BufferCmd, LogicalTreesCmd, RemapTimingCmd};
use sc_opt::buffering::{BufferTrial, LogicalTrees};
use sc_opt::remap::RemapTiming;

use crate::clock_gate::ClockGateCmd;
use crate::datapath::DatapathCmd;
use crate::dft::insert::ScanCmd;
use crate::logic_opt::LogicOptCmd;
use crate::lower::LowerCmd;
use crate::map::MapCmd;
use crate::remove_unread::RemoveUnreadCmd;
use crate::tie::InsertTiesCmd;
use crate::uniquify::UniquifyCmd;
use sc_opt::datapath::Datapath;
use sc_synth::{
    Canonicalize, ClockGating, CsaMerge, Dce, ExpandArrayGet, ExpandShiftx, FfExtract, Gvn,
    InsertTies, LegalizeDff, LogicOpt, Lower, MemoryMap, ResourceShare, RetypeArrayReg, Scan,
    Scorr, SeqConstprop, Sroa, Techmap, Uniquify, WidthReduce, netlist_codes, runner_codes,
    techmap_codes,
};

/// The default pipeline of `elaborate`.
pub(crate) const ELABORATE: HostedPipeline = HostedPipeline {
    command: "elaborate",
    stage: "",
    meta: None,
    passes: &[
        FfExtract::META,
        WidthReduce::META,
        Gvn::META,
        Canonicalize::META,
        ResourceShare::META,
    ],
    subject: runner_codes,
    defaults: &[],
};

/// The default pipeline of the stage `lower` of `synthesize`.
pub(crate) const LOWER: HostedPipeline = HostedPipeline {
    command: "synthesize",
    stage: "lower",
    meta: Some(|| LowerCmd.meta()),
    passes: &[
        MemoryMap::META,
        RetypeArrayReg::META,
        Sroa::META,
        FfExtract::META,
        ExpandArrayGet::META,
        ExpandShiftx::META,
        CsaMerge::META,
        Lower::META,
    ],
    subject: runner_codes,
    defaults: &[],
};

/// The default pipeline of the stage `dce` of `synthesize`.
pub(crate) const DCE: HostedPipeline = HostedPipeline {
    command: "synthesize",
    stage: "dce",
    meta: Some(|| RemoveUnreadCmd.meta()),
    passes: &[
        LegalizeDff::META,
        SeqConstprop::META,
        Scorr::META,
        Dce::META,
    ],
    subject: runner_codes,
    defaults: &[],
};

/// The default pipeline of the stage `logic_opt` of `synthesize`.
pub(crate) const LOGIC_OPT: HostedPipeline = HostedPipeline {
    command: "synthesize",
    stage: "logic_opt",
    meta: Some(|| LogicOptCmd.meta()),
    passes: &[LogicOpt::META],
    subject: runner_codes,
    defaults: &[],
};

/// The default pipeline of the stage `clock_gating` of `synthesize`.
pub(crate) const CLOCK_GATING: HostedPipeline = HostedPipeline {
    command: "synthesize",
    stage: "clock_gating",
    meta: Some(|| ClockGateCmd.meta()),
    passes: &[ClockGating::META],
    subject: runner_codes,
    defaults: &[],
};

/// The default pipeline of the stage `datapath` of `synthesize`.
pub(crate) const DATAPATH: HostedPipeline = HostedPipeline {
    command: "synthesize",
    stage: "datapath",
    meta: Some(|| DatapathCmd.meta()),
    passes: &[Datapath::META],
    subject: runner_codes,
    defaults: &[],
};

/// The default pipeline of the stage `map` of `synthesize`.
pub(crate) const MAP: HostedPipeline = HostedPipeline {
    command: "synthesize",
    stage: "map",
    meta: Some(|| MapCmd.meta()),
    passes: &[Techmap::META],
    subject: techmap_codes,
    defaults: &[],
};

/// The default pipeline of the stage `uniquify` of `synthesize`.
pub(crate) const UNIQUIFY: HostedPipeline = HostedPipeline {
    command: "synthesize",
    stage: "uniquify",
    meta: Some(|| UniquifyCmd.meta()),
    passes: &[Uniquify::META],
    subject: netlist_codes,
    defaults: &[],
};

/// The default pipeline of the stage `scan` of `synthesize`.
pub(crate) const SCAN: HostedPipeline = HostedPipeline {
    command: "synthesize",
    stage: "scan",
    meta: Some(|| ScanCmd.meta()),
    passes: &[Scan::META],
    subject: netlist_codes,
    defaults: &[],
};

/// The default pipeline of the stage `remap` of `synthesize`.
pub(crate) const REMAP: HostedPipeline = HostedPipeline {
    command: "synthesize",
    stage: "remap",
    meta: Some(|| RemapTimingCmd.meta()),
    passes: &[RemapTiming::META],
    subject: netlist_codes,
    defaults: &[],
};

/// The default pipeline of the stage `ties` of `synthesize`.
pub(crate) const TIES: HostedPipeline = HostedPipeline {
    command: "synthesize",
    stage: "ties",
    meta: Some(|| InsertTiesCmd.meta()),
    passes: &[InsertTies::META],
    subject: netlist_codes,
    defaults: &[],
};

/// The default pipeline of the stage `logical_trees` of `synthesize`.
pub(crate) const LOGICAL_TREES: HostedPipeline = HostedPipeline {
    command: "synthesize",
    stage: "logical_trees",
    meta: Some(|| LogicalTreesCmd.meta()),
    passes: &[LogicalTrees::META],
    subject: netlist_codes,
    defaults: &[],
};

/// The default pipeline of the stage `buffer` of `synthesize`.
pub(crate) const BUFFER: HostedPipeline = HostedPipeline {
    command: "synthesize",
    stage: "buffer",
    meta: Some(|| BufferCmd.meta()),
    passes: &[BufferTrial::META],
    subject: netlist_codes,
    defaults: &[],
};

/// The default pipeline of every command of this crate that runs passes.
pub static PIPELINES: &[HostedPipeline] = &[
    ELABORATE,
    LOWER,
    DCE,
    LOGIC_OPT,
    CLOCK_GATING,
    DATAPATH,
    MAP,
    UNIQUIFY,
    SCAN,
    REMAP,
    TIES,
    LOGICAL_TREES,
    BUFFER,
];
