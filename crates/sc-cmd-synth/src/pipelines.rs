//! The pipelines of the commands of this crate: the passes each command runs, in order.
//!
//! The registry checks each one against the command (`Registry::finish`): knobs, codes, phases,
//! parts written, options, check knob and facts.

use sc_api::command::Command as _;
use sc_pass::HostedPipeline;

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
    Canonicalize, ClockGating, Dce, ExpandArrayGet, ExpandShiftx, FfExtract, Gvn, InsertTies,
    LogicOpt, Lower, MemoryMap, ResourceShare, Scan, Scorr, SeqConstprop, Sroa, Techmap, Uniquify,
    WidthReduce, netlist_codes, runner_codes, techmap_codes,
};

/// The default pipeline of every command of this crate that runs passes.
pub static PIPELINES: &[HostedPipeline] = &[
    HostedPipeline {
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
    },
    HostedPipeline {
        command: "synthesize",
        stage: "lower",
        meta: Some(|| LowerCmd.meta()),
        passes: &[
            MemoryMap::META,
            Sroa::META,
            ExpandArrayGet::META,
            ExpandShiftx::META,
            Lower::META,
        ],
        subject: runner_codes,
    },
    HostedPipeline {
        command: "synthesize",
        stage: "dce",
        meta: Some(|| RemoveUnreadCmd.meta()),
        passes: &[SeqConstprop::META, Scorr::META, Dce::META],
        subject: runner_codes,
    },
    HostedPipeline {
        command: "synthesize",
        stage: "logic_opt",
        meta: Some(|| LogicOptCmd.meta()),
        passes: &[LogicOpt::META],
        subject: runner_codes,
    },
    HostedPipeline {
        command: "synthesize",
        stage: "clock_gating",
        meta: Some(|| ClockGateCmd.meta()),
        passes: &[ClockGating::META],
        subject: runner_codes,
    },
    HostedPipeline {
        command: "synthesize",
        stage: "datapath",
        meta: Some(|| DatapathCmd.meta()),
        passes: &[Datapath::META],
        subject: runner_codes,
    },
    HostedPipeline {
        command: "synthesize",
        stage: "map",
        meta: Some(|| MapCmd.meta()),
        passes: &[Techmap::META],
        subject: techmap_codes,
    },
    HostedPipeline {
        command: "synthesize",
        stage: "uniquify",
        meta: Some(|| UniquifyCmd.meta()),
        passes: &[Uniquify::META],
        subject: netlist_codes,
    },
    HostedPipeline {
        command: "synthesize",
        stage: "scan",
        meta: Some(|| ScanCmd.meta()),
        passes: &[Scan::META],
        subject: netlist_codes,
    },
    HostedPipeline {
        command: "synthesize",
        stage: "ties",
        meta: Some(|| InsertTiesCmd.meta()),
        passes: &[InsertTies::META],
        subject: netlist_codes,
    },
];
