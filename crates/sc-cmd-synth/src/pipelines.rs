//! The pipelines of the commands of this crate: the passes each command runs, in order.
//!
//! The registry checks each one against the command (`Registry::finish`): knobs, codes, phases,
//! parts written, options, check knob and facts.

use craft_api::command::Command as _;
use craft_pass::{DefaultValue, HostedPipeline, PassDefault};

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
use sc_opt::datapath::tree::TreeArrival;
use sc_opt::late_cofactor::LateCofactor;
use sc_opt::relax_area::RelaxArea;
use sc_synth::{
    Canonicalize, ClockGating, CsaMerge, Dce, ExpandArrayGet, ExpandMul, ExpandShiftx, ExpandXor,
    FfExtract, FlattenArrayReg, Gvn, Inline, InsertTies, LegalizeBooth, LegalizeDff, LogicCommand,
    Lower, MarkArrayReads, MemoryMap, MemoryShare, PortConstants, Predecode, RefineUndef,
    ResourceShare, RetypeArrayReg, Scan, Scorr, SeqConstprop, SplitHoldRuns, Sroa, Techmap,
    Uniquify, WidthReduce, netlist_codes, runner_codes, techmap_codes,
};

/// The default pipeline of `elaborate`.
pub(crate) const ELABORATE: HostedPipeline = HostedPipeline {
    command: "elaborate",
    stage: "",
    meta: None,
    passes: &[
        MarkArrayReads::META,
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
        MemoryShare::META,
        MemoryMap::META,
        RetypeArrayReg::META,
        FlattenArrayReg::META,
        Sroa::META,
        SplitHoldRuns::META,
        FfExtract::META,
        WidthReduce::META,
        Gvn::META,
        Canonicalize::META,
        ResourceShare::META,
        ExpandArrayGet::META,
        ExpandShiftx::META,
        Predecode::META,
        RefineUndef::META,
        CsaMerge::META,
        ExpandMul::META,
        LegalizeBooth::META,
        Lower::META,
        PortConstants::META,
        Inline::META,
    ],
    subject: runner_codes,
    // The second `canonicalize` keeps the free values of the reads that `sroa` made: the rule
    // `undef_arm` is the business of `refine_undef`, which writes its records.
    defaults: &[PassDefault {
        at: 9,
        options: &[("undef", DefaultValue::Bool(false))],
    }],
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

/// The default pipeline of the stage `logic_opt` of `synthesize`: the script of the logic
/// optimisation, one pass per command on the whole body, each ending in a compaction. This is the
/// one place that says the order: the XOR rows are three ANDs first, then `balance`, `rewrite`,
/// `refactor`, `balance`, `rewrite`, `rewrite -z`, `balance`, `refactor -z`, `rewrite -z`,
/// `balance`, `resub -K 6 -N 2`, the sweep (`fraig`, budget `logic_opt.conflicts`) and `dc2`;
/// then `fx` (the area cover and the extraction of common divisors), the thirteen commands of
/// the script once more and a last `balance`, because nothing balances the body after the last
/// `dc2`; then `late_cofactor` (`sc-opt`), which the stage runs only with
/// `logic_opt.late_cofactor` on (the default), and last `relax_area` (`sc-opt`), which runs the
/// area forms where a trial map shows slack and which the stage runs only with
/// `logic_opt.relax_area` on.
pub(crate) const LOGIC_OPT: HostedPipeline = HostedPipeline {
    command: "synthesize",
    stage: "logic_opt",
    meta: Some(|| LogicOptCmd.meta()),
    passes: &[
        ExpandXor::META,
        LogicCommand::BALANCE,
        LogicCommand::REWRITE,
        LogicCommand::REFACTOR,
        LogicCommand::BALANCE,
        LogicCommand::REWRITE,
        LogicCommand::REWRITE,
        LogicCommand::BALANCE,
        LogicCommand::REFACTOR,
        LogicCommand::REWRITE,
        LogicCommand::BALANCE,
        LogicCommand::RESUB,
        LogicCommand::FRAIG,
        LogicCommand::DC2,
        LogicCommand::FX,
        LogicCommand::BALANCE,
        LogicCommand::REWRITE,
        LogicCommand::REFACTOR,
        LogicCommand::BALANCE,
        LogicCommand::REWRITE,
        LogicCommand::REWRITE,
        LogicCommand::BALANCE,
        LogicCommand::REFACTOR,
        LogicCommand::REWRITE,
        LogicCommand::BALANCE,
        LogicCommand::RESUB,
        LogicCommand::FRAIG,
        LogicCommand::DC2,
        LogicCommand::BALANCE,
        LateCofactor::META,
        RelaxArea::META,
    ],
    subject: runner_codes,
    defaults: &[
        PassDefault {
            at: 6,
            options: &[("zeros", DefaultValue::Bool(true))],
        },
        PassDefault {
            at: 8,
            options: &[("zeros", DefaultValue::Bool(true))],
        },
        PassDefault {
            at: 9,
            options: &[("zeros", DefaultValue::Bool(true))],
        },
        PassDefault {
            at: 11,
            options: &[("k", DefaultValue::Int(6)), ("n", DefaultValue::Int(2))],
        },
        PassDefault {
            at: 20,
            options: &[("zeros", DefaultValue::Bool(true))],
        },
        PassDefault {
            at: 22,
            options: &[("zeros", DefaultValue::Bool(true))],
        },
        PassDefault {
            at: 23,
            options: &[("zeros", DefaultValue::Bool(true))],
        },
        PassDefault {
            at: 25,
            options: &[("k", DefaultValue::Int(6)), ("n", DefaultValue::Int(2))],
        },
    ],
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
    passes: &[TreeArrival::META, Datapath::META],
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
