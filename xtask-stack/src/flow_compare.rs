//! `cargo xtask bench flow-compare`: our whole flow against OpenROAD-flow-scripts (ORFS), side
//! by side, each from the same RTL and constraints, at the same clock period and on the same kit.
//!
//! Ours is `bench corpus pnr` of the variant. Its `flow.sdc` is the constraint file both flows
//! read, so the period comes from where the variant gets it. ORFS runs from the file list of the
//! variant with its own synthesis (`ref_pnr::FullJob`), through the final report. The run of ORFS
//! is kept under a key of the pinned tools, the configuration and the constraint text, and used
//! again unless `--fresh` is given.
//!
//! Every number is a row of [`SPECS`] and every row states how far it is like for like. A number
//! that one tool has no step for is [`Cell::Absent`], one that could not be read is
//! [`Cell::Failed`] with the reason; neither is ever a zero. A failed step ends that side's flow,
//! the rows that follow are failed and the other side goes on. Rule violations, open nets and
//! negative slack are results.
//!
//! The same external measure judges both sides wherever one exists: `OpenSTA` in `OpenROAD` on each
//! post-CTS DEF for the clock tree (`cts_compare::or_eval`), `drt::check_drc` on each routed DEF
//! (`drc_compare::compare_def`, its markers confirmed against `sc-drc`, the worker-edge artifacts left out), `report_wire_length -detailed_route` and the vias of the DEF, and
//! the standalone `OpenSTA` on the netlist and the placement wire estimate that `OpenROAD` writes
//! from each routed DEF. Needs `nix develop .#ref`. Not part of CI; the tests are.

#![allow(
    clippy::cast_precision_loss,
    reason = "counts and times in a report; the counts stay far below 2^52"
)]

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use crate::pulp::elaborate::{git, load_average, machine, read};
use crate::pulp::kit::Kit;
use crate::pulp::manifest::{MANIFEST, Manifest};
use crate::pulp::pnr;
use crate::pulp::proctree::Measured;
use crate::pulp::results::{Machine, utc_stamp, write_new};
use crate::ref_pnr::{FullJob, FullRun, RtlSources};

/// The version of the record layout.
pub(crate) const SCHEMA_VERSION: u32 = 1;
/// The folder of the records of a run that is not recorded.
const SCRATCH_DIR: &str = "target/bench/flow-compare";
/// The folder of the recorded records.
const RESULTS_DIR: &str = "bench/results/flow-compare";
/// The file of the ORFS side in its kept run.
const ORFS_SIDE: &str = "orfs-side.json";
/// The wall time limit of each ORFS stage when `--timeout` is omitted, in seconds.
const DEFAULT_STAGE_TIMEOUT_S: u64 = 7200;
/// The memory cap of each ORFS stage when `--mem-cap-gib` is omitted.
const DEFAULT_STAGE_CAP_GIB: u64 = 32;
/// The CPU limit of a run of our flow when `--cpu-limit` is omitted, in seconds.
const DEFAULT_CPU_LIMIT_S: u64 = 20_000;

/// The command line of `bench flow-compare`.
pub(crate) struct Options {
    pub variant: String,
    pub kit: Kit,
    pub threads: u32,
    pub timeout_s: Option<u64>,
    pub mem_cap_gib: Option<u64>,
    pub cpu_limit_s: Option<u64>,
    /// Run ORFS again even if a kept run has the same key.
    pub fresh: bool,
    pub record: bool,
    /// Steps of our flow whose checkpoints stay (`run-<step>/` of the variant folder), for
    /// `bench stage-timing`.
    pub keep_steps: Vec<String>,
}

/// One number of one tool.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Cell {
    Value(f64),
    /// The tool has no step or number for this; the text says what it does not do.
    Absent(String),
    /// The tool has the number, but a step failed or its output could not be read.
    Failed(String),
}

impl Cell {
    /// The text of the cell in the table, with `digits` decimals.
    fn show(&self, digits: usize) -> String {
        match self {
            Cell::Value(v) => format!("{v:.digits$}"),
            Cell::Absent(_) => "absent".to_owned(),
            Cell::Failed(_) => "failed".to_owned(),
        }
    }
}

/// The keys of the clock timing of a post-CTS DEF ([`Judge::clock`]).
const CLOCK_KEYS: [&str; 9] = [
    "cts_latency_min",
    "cts_latency_max",
    "cts_skew",
    "cts_pair_skew",
    "cts_setup_wns",
    "cts_setup_tns",
    "cts_hold_wns",
    "cts_hold_tns",
    "io_latency",
];

/// The keys of the standalone `OpenSTA` run on a routed DEF ([`Judge::timing`]).
const STA_KEYS: [&str; 5] = [
    "sta_wns",
    "sta_tns",
    "sta_violators",
    "sta_hold_wns",
    "sta_hold_tns",
];

/// The numbers of one side, by the keys of [`SPECS`].
type Facts = BTreeMap<String, Cell>;

/// One row of the comparison.
struct Spec {
    stage: &'static str,
    key: &'static str,
    label: &'static str,
    unit: &'static str,
    digits: usize,
    /// Where the row is not like for like, or that it is and by which measure.
    note: &'static str,
}

const N_SYNTH: &str = "Both from the written netlist with the Liberty areas of the kit. Ours includes the buffer trees of opt.buffer and ties; ORFS is Yosys and ABC with no buffering. Not like for like: each tool's own synthesis.";
const N_PLACE: &str = "Half perimeter over the signal and clock nets, same definition, after detailed placement and before the clock tree. ORFS placement is timing and routability driven at the platform density 0.60 with its repair and sizing inside; ours is wirelength driven at target density 1.0 with design rule repair and no gate sizing.";
const N_CTS_STA: &str = "OpenSTA inside OpenROAD on each post-CTS DEF: propagated clocks, the same placement wire estimate with the platform RC. Same measure; ORFS trees also went through repair_timing (hold buffers and sizing); ours went through the timing and hold steps of the flow, which come after the clock tree.";
const N_CTS_SLACK: &str = "OpenSTA inside OpenROAD on each post-CTS DEF, same script on both sides: propagated real clock, the same placement wire estimate with the platform RC, and the I/O delays moved by the median late rising arrival of the register clock pins of their clock (the rule of timing.set_io_latency, written in Tcl for both sides, so ours is not read from our timer; the clock groups and other clock constraints of the SDC stay). Same measure on different netlists; ORFS ran repair_timing at CTS, ours the flow steps after the tree.";
const N_IOLAT: &str = "The median of the same script (the lower middle of an even count), in ps. Same measure on different trees.";
const N_CTS_BUF: &str = "Clock repeaters by cts.report; ORFS tree adopted from its DEF by cts.adopt. Same measure; hold buffers are not in this row.";
const N_HOLD: &str = "ORFS: the log of repair_timing in its CTS stage. Ours: the buffers that opt.repair_timing in hold mode inserted and kept. Both are the tool's own count.";
const N_SIZE: &str = "ORFS log of repair_timing and repair_design from placement to global route. Ours: the cells upsized and downsized by the timing repair steps (opt.repair_timing, setup and hold mode) of the flow; opt.repair_design upsizes drivers for the design rules and reports no such count, and nothing runs at global route. Each tool's own count of cells it resized; not like for like.";
const N_GRT_WIRE: &str = "Each tool's own report, in the same form (one GCell side per straight run). ORFS repairs and reroutes incrementally inside global routing, on its own GCell grid and layer adjustment; ours is one route on the kit grid, no repair.";
const N_GRT_VIA: &str = "Each tool's own count. ORFS: the last `Final number of vias`, before its incremental repair where that reports none; ours the via levels of the kept route.";
const N_GRT_OVER: &str = "Tracks above capacity summed over GCell and layer. ORFS from its final congestion report, with its layer adjustment subtracted from capacity; ours from the map of route.global with its own reduction of the capacity.";
const N_DRT_WIRE: &str = "report_wire_length -detailed_route on each routed DEF, same measure. ORFS iterates detailed routing and repairs antennas; ours is a first pass.";
const N_DRT_VIA: &str = "Vias of the NETS section of each routed DEF, same measure. ORFS iterates detailed routing; ours is a first pass.";
const N_DRT_DRC: &str = "drt::check_drc on each routed DEF, 8 by 8 tiles, same checker; markers that vanish when their own rectangle is the check box (worker-edge artifacts) are left out. ORFS iterates detailed routing until clean or its limit; ours is a first pass with no rip-up. Not like for like.";
const N_DRT_OWN: &str = "Each tool's own checker: ours route.check over regular wiring (sc-drc), ORFS its last iteration in the log. Different checkers; ORFS iterates, ours is a first pass.";
const N_DRT_FIRST: &str = "The nearest thing to like for like on effort: ORFS's own count at the end of its first iteration, ours route.check after our only pass. Different checkers.";
const N_OPENS: &str = "Ours from route.detailed. ORFS reports no count of open nets in its logs; it stops on what it cannot route.";
const N_STA: &str = "Standalone OpenSTA on each netlist, with the SPEF that OpenROAD estimates from each routed DEF (estimate_parasitics -placement, platform RC), propagated clocks, same SDC. Estimated wires on both: routing is not seen, there is no extraction here. The I/O delays are moved by the median latency of the register clock pins, as in the CTS rows. Both flows fix hold and size gates behind it, each with its own tool.";
const N_RCX: &str = "ORFS's own final report on wires extracted by OpenRCX, after fill. We use estimated wires and have no extraction, so ours is absent.";

/// The rows of the comparison, in flow order.
const SPECS: &[Spec] = &[
    Spec {
        stage: "synth",
        key: "synth_cells",
        label: "cells",
        unit: "",
        digits: 0,
        note: N_SYNTH,
    },
    Spec {
        stage: "synth",
        key: "synth_area",
        label: "area",
        unit: "um2",
        digits: 1,
        note: N_SYNTH,
    },
    Spec {
        stage: "place",
        key: "place_hpwl",
        label: "HPWL",
        unit: "um",
        digits: 0,
        note: N_PLACE,
    },
    Spec {
        stage: "cts",
        key: "cts_latency_min",
        label: "latency min",
        unit: "ps",
        digits: 1,
        note: N_CTS_STA,
    },
    Spec {
        stage: "cts",
        key: "cts_latency_max",
        label: "latency max",
        unit: "ps",
        digits: 1,
        note: N_CTS_STA,
    },
    Spec {
        stage: "cts",
        key: "cts_skew",
        label: "global skew",
        unit: "ps",
        digits: 1,
        note: N_CTS_STA,
    },
    Spec {
        stage: "cts",
        key: "cts_pair_skew",
        label: "worst pair skew, setup",
        unit: "ps",
        digits: 1,
        note: N_CTS_STA,
    },
    Spec {
        stage: "cts",
        key: "cts_setup_wns",
        label: "setup WNS",
        unit: "ps",
        digits: 1,
        note: N_CTS_SLACK,
    },
    Spec {
        stage: "cts",
        key: "cts_setup_tns",
        label: "setup TNS",
        unit: "ps",
        digits: 0,
        note: N_CTS_SLACK,
    },
    Spec {
        stage: "cts",
        key: "cts_hold_wns",
        label: "hold WNS",
        unit: "ps",
        digits: 1,
        note: N_CTS_SLACK,
    },
    Spec {
        stage: "cts",
        key: "cts_hold_tns",
        label: "hold TNS",
        unit: "ps",
        digits: 0,
        note: N_CTS_SLACK,
    },
    Spec {
        stage: "cts",
        key: "io_latency",
        label: "I/O latency",
        unit: "ps",
        digits: 1,
        note: N_IOLAT,
    },
    Spec {
        stage: "cts",
        key: "cts_buffers",
        label: "clock buffers",
        unit: "",
        digits: 0,
        note: N_CTS_BUF,
    },
    Spec {
        stage: "cts",
        key: "hold_buffers",
        label: "hold buffers",
        unit: "",
        digits: 0,
        note: N_HOLD,
    },
    Spec {
        stage: "cts",
        key: "resized",
        label: "instances resized",
        unit: "",
        digits: 0,
        note: N_SIZE,
    },
    Spec {
        stage: "groute",
        key: "grt_wire",
        label: "wire",
        unit: "um",
        digits: 0,
        note: N_GRT_WIRE,
    },
    Spec {
        stage: "groute",
        key: "grt_vias",
        label: "vias",
        unit: "",
        digits: 0,
        note: N_GRT_VIA,
    },
    Spec {
        stage: "groute",
        key: "grt_overflow",
        label: "overflow",
        unit: "tracks",
        digits: 0,
        note: N_GRT_OVER,
    },
    Spec {
        stage: "droute",
        key: "drt_wire",
        label: "wire",
        unit: "um",
        digits: 0,
        note: N_DRT_WIRE,
    },
    Spec {
        stage: "droute",
        key: "drt_vias",
        label: "vias",
        unit: "",
        digits: 0,
        note: N_DRT_VIA,
    },
    Spec {
        stage: "droute",
        key: "drt_check_drc",
        label: "violations, check_drc",
        unit: "",
        digits: 0,
        note: N_DRT_DRC,
    },
    Spec {
        stage: "droute",
        key: "drt_own",
        label: "violations, own checker",
        unit: "",
        digits: 0,
        note: N_DRT_OWN,
    },
    Spec {
        stage: "droute",
        key: "drt_first",
        label: "violations, first pass",
        unit: "",
        digits: 0,
        note: N_DRT_FIRST,
    },
    Spec {
        stage: "droute",
        key: "drt_opens",
        label: "open nets",
        unit: "",
        digits: 0,
        note: N_OPENS,
    },
    Spec {
        stage: "timing",
        key: "sta_wns",
        label: "setup WNS, OpenSTA",
        unit: "ps",
        digits: 1,
        note: N_STA,
    },
    Spec {
        stage: "timing",
        key: "sta_tns",
        label: "setup TNS, OpenSTA",
        unit: "ps",
        digits: 0,
        note: N_STA,
    },
    Spec {
        stage: "timing",
        key: "sta_violators",
        label: "setup violators, OpenSTA",
        unit: "",
        digits: 0,
        note: N_STA,
    },
    Spec {
        stage: "timing",
        key: "sta_hold_wns",
        label: "hold WNS, OpenSTA",
        unit: "ps",
        digits: 1,
        note: N_STA,
    },
    Spec {
        stage: "timing",
        key: "sta_hold_tns",
        label: "hold TNS, OpenSTA",
        unit: "ps",
        digits: 0,
        note: N_STA,
    },
    Spec {
        stage: "timing",
        key: "rcx_wns",
        label: "setup WNS, extracted",
        unit: "ps",
        digits: 1,
        note: N_RCX,
    },
    Spec {
        stage: "timing",
        key: "rcx_tns",
        label: "setup TNS, extracted",
        unit: "ps",
        digits: 0,
        note: N_RCX,
    },
    Spec {
        stage: "timing",
        key: "rcx_hold_wns",
        label: "hold WNS, extracted",
        unit: "ps",
        digits: 1,
        note: N_RCX,
    },
];

/// The differences that hold for the whole comparison.
const CAVEATS: &[&str] = &[
    "Each flow synthesises the RTL itself, so the two sides place and route different netlists from the first row on.",
    "ORFS runs repair_timing (setup and hold) at CTS and global route; we run opt.repair_timing for setup after the placement steps and the clock tree and in hold mode after the clock tree, and nothing at global route (no gate sizing there). Our repair after the clock tree (opt.repair_design and legalisation, in the stage `cts`) fixes design rules only.",
    "We use estimated wires and have no extraction; the common timing rows use the placement estimate on both sides, the extracted rows are ORFS only.",
    "ORFS iterates detailed routing and repairs antennas; we run a first pass with no rip-up.",
    "ORFS adds filler cells and a density fill after routing; we add neither. The routed DEF of ORFS is read before fill.",
    "The cost of a stage is what the stage runs: ORFS pin access is in global route and ours in detailed route; ORFS loads a database per stage and ours a checkpoint per step; our stage `checks` has no ORFS counterpart.",
    "Global placement differs by design: ORFS is timing and routability driven at the platform density; ours is wirelength driven at target density 1.0, the default of the knob. The wire and congestion rows after placement follow from that.",
    "ORFS places pins with its own placer and builds its own grid from the platform PDN; ours uses the plan of the same platform file. The floorplan numbers (utilisation, aspect ratio, margin, pin layers) are the same.",
];

/// The name of a kit in the record.
fn kit_name(kit: Kit) -> &'static str {
    match kit {
        Kit::Sky130 => "sky130",
        Kit::Asap7 => "asap7",
    }
}

/// The options of the package (`slang_args::PACKAGE_ARGS`) that the ORFS synthesis does not take
/// from us: `--compat=vcs` it passes itself, `--compat-mode` is the mode of the plugin of the
/// package's own script.
const ORFS_SLANG_ARGS: [&str; 2] = ["--compat=vcs", "--compat-mode"];

/// The cost of one stage of one flow.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Cost {
    pub wall_s: f64,
    pub cpu_s: f64,
    /// The largest resident set of a single process, in MiB.
    pub max_rss_mib: u64,
    /// The load average before the first step of the stage.
    pub load: String,
}

/// Adds one step to the stage it belongs to, in flow order.
fn add_cost(
    costs: &mut Vec<(String, Cost)>,
    stage: &str,
    wall_s: f64,
    cpu_s: f64,
    rss: u64,
    load: &str,
) {
    match costs.iter_mut().find(|c| c.0 == stage) {
        Some((_, c)) => {
            c.wall_s += wall_s;
            c.cpu_s += cpu_s;
            c.max_rss_mib = c.max_rss_mib.max(rss);
        }
        None => costs.push((
            stage.to_owned(),
            Cost {
                wall_s,
                cpu_s,
                max_rss_mib: rss,
                load: load.to_owned(),
            },
        )),
    }
}

/// The comparison stage of a step of our flow; `None` for a step that this table does not know.
fn our_stage(step: &str) -> Option<&'static str> {
    Some(match step {
        "load" | "read" | "elaborate" | "lower" | "sweep" | "inline" | "sweep_flat" | "opt"
        | "constraints" | "map" | "uniquify" | "map_delay" | "ties" | "drc_before" | "buffer"
        | "drc_after" | "check" | "verilog" => "synth",
        "flatten" | "floorplan" | "place_macros" | "taps" | "supply" | "pdn_plan" | "pdn"
        | "pdn_check" | "halos" | "legalize_halo" => "floorplan",
        "global_first" | "pins" | "global" | "pins_again" | "repair" | "legalize"
        | "split_ties" | "detailed" | "repair_legal" | "legalize_new" | "timing_gp"
        | "timing_legal" => "place",
        "cts_check" | "cts" | "cts_refine" | "io_latency" | "timing_cts" | "timing_hold"
        | "repair_last" | "legalize_last" | "repair_again" | "legalize_again" | "repair_third"
        | "legalize_third" | "repair_fourth" | "legalize_fourth" | "cts_report" => "cts",
        "fill" | "fill_check" | "place_check" | "drc" | "def" | "gds" => "checks",
        "groute" | "guides" => "groute",
        "droute" | "timing_route" | "routed_def" | "antenna" => "droute",
        _ => return None,
    })
}

/// The comparison stage of a stage of ORFS.
fn orfs_stage(name: &str) -> &'static str {
    match name.split('_').next().unwrap_or("") {
        "1" => "synth",
        "2" => "floorplan",
        "3" => "place",
        "4" => "cts",
        _ if name.starts_with("5_1") => "groute",
        _ if name.starts_with("5_2") => "droute",
        _ => "finish",
    }
}

/// The order of the stages in the table.
const STAGES: [&str; 8] = [
    "synth",
    "floorplan",
    "place",
    "cts",
    "checks",
    "groute",
    "droute",
    "finish",
];

/// One row of the record.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Row {
    pub stage: String,
    pub key: String,
    pub label: String,
    pub unit: String,
    pub ours: Cell,
    pub orfs: Cell,
    pub note: String,
}

/// The cost of one stage on both sides; a stage a flow does not have is absent.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct StageCost {
    pub stage: String,
    pub ours: Option<Cost>,
    pub orfs: Option<Cost>,
}

/// The ORFS side, as it is kept beside its run.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct OrfsSide {
    pub key: String,
    pub facts: Facts,
    pub costs: Vec<(String, Cost)>,
    /// The markers of `drt::check_drc` per type.
    pub drc_kinds: BTreeMap<String, u64>,
    /// What failed, with the reason.
    pub failed: Vec<String>,
    /// The output folder of the run.
    pub dir: String,
}

/// One comparison.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Record {
    pub schema_version: u32,
    #[serde(rename = "sweep_id")]
    pub id: String,
    pub target_id: String,
    pub design_id: String,
    pub top: String,
    pub kit: String,
    /// The clock period both flows read, in ps: of the constraint file both read.
    pub period_ps: f64,
    /// Where the variant's period comes from, as the row of our flow records it.
    pub period_source: Option<String>,
    /// The constraint file both flows read.
    pub sdc: String,
    pub siliconcraft_commit: String,
    pub siliconcraft_dirty: bool,
    pub flake_lock_sha256: String,
    pub orfs_version: String,
    pub openroad_version: String,
    pub threads: u32,
    pub machine: Machine,
    /// The key of the kept run of ORFS, and whether this comparison used a kept run.
    pub orfs_key: String,
    pub orfs_reused: bool,
    pub rows: Vec<Row>,
    pub stages: Vec<StageCost>,
    /// The markers of `drt::check_drc` per type on our DEF and on that of ORFS.
    pub drc_kinds_ours: BTreeMap<String, u64>,
    pub drc_kinds_orfs: BTreeMap<String, u64>,
    pub caveats: Vec<String>,
    /// Steps that failed on either side, with the reason.
    pub failed: Vec<String>,
    pub loadavg_start: String,
    pub loadavg_end: String,
}

/// The rows from the numbers of both sides. A key a side does not hold is a failed cell.
fn rows(ours: &Facts, orfs: &Facts) -> Vec<Row> {
    let get = |f: &Facts, k: &str| {
        f.get(k)
            .cloned()
            .unwrap_or_else(|| Cell::Failed("not measured".to_owned()))
    };
    SPECS
        .iter()
        .map(|s| Row {
            stage: s.stage.to_owned(),
            key: s.key.to_owned(),
            label: s.label.to_owned(),
            unit: s.unit.to_owned(),
            ours: get(ours, s.key),
            orfs: get(orfs, s.key),
            note: s.note.to_owned(),
        })
        .collect()
}

/// The cost of each stage on both sides, in the order of [`STAGES`].
fn stage_costs(ours: &[(String, Cost)], orfs: &[(String, Cost)]) -> Vec<StageCost> {
    let of = |v: &[(String, Cost)], s: &str| v.iter().find(|c| c.0 == s).map(|c| c.1.clone());
    STAGES
        .iter()
        .filter(|s| of(ours, s).is_some() || of(orfs, s).is_some())
        .map(|s| StageCost {
            stage: (*s).to_owned(),
            ours: of(ours, s),
            orfs: of(orfs, s),
        })
        .collect()
}

/// The table of the terminal: the numbers, each with the number of its note, the cost per stage,
/// the markers per type, the notes, the differences of the whole comparison and what failed.
#[allow(
    clippy::too_many_lines,
    reason = "the parts of the table in the order they print"
)]
pub(crate) fn table(r: &Record) -> String {
    let mut t = String::new();
    let _ = writeln!(
        t,
        "{} on {}: clock period {} ps ({}; {}), {} threads, {} of ORFS{}",
        r.design_id,
        r.kit,
        r.period_ps,
        r.period_source.as_deref().unwrap_or("source not recorded"),
        r.sdc,
        r.threads,
        r.orfs_version,
        if r.orfs_reused { " (kept run)" } else { "" },
    );
    let mut notes: Vec<&str> = Vec::new();
    let mut note_no = |n: &'static str| -> usize {
        if let Some(i) = notes.iter().position(|x| *x == n) {
            i + 1
        } else {
            notes.push(n);
            notes.len()
        }
    };
    let _ = writeln!(
        t,
        "{:<8}{:<28}{:<8}{:>14}{:>14}  note",
        "stage", "number", "unit", "ours", "ORFS"
    );
    for (row, s) in r.rows.iter().zip(SPECS) {
        let _ = writeln!(
            t,
            "{:<8}{:<28}{:<8}{:>14}{:>14}  [{}]",
            row.stage,
            row.label,
            row.unit,
            row.ours.show(s.digits),
            row.orfs.show(s.digits),
            note_no(s.note),
        );
    }
    let cost = |c: &Option<Cost>| {
        c.as_ref().map_or_else(
            || format!("{:>9}{:>10}{:>9}  {:<16}", "absent", "absent", "absent", ""),
            |c| {
                format!(
                    "{:>9.1}{:>10.1}{:>9}  {:<16}",
                    c.wall_s, c.cpu_s, c.max_rss_mib, c.load
                )
            },
        )
    };
    let _ = writeln!(
        t,
        "\n{:<10}{:<46}ORFS: wall s, CPU s, peak MiB, load",
        "stage", "ours: wall s, CPU s, peak MiB, load"
    );
    for s in &r.stages {
        let _ = writeln!(t, "{:<10}{}  {}", s.stage, cost(&s.ours), cost(&s.orfs));
    }
    let kinds = |m: &BTreeMap<String, u64>| {
        m.iter()
            .map(|(k, v)| format!("{k} {v}"))
            .collect::<Vec<_>>()
            .join(", ")
    };
    let _ = writeln!(t, "\ncheck_drc, ours: {}", kinds(&r.drc_kinds_ours));
    let _ = writeln!(t, "check_drc, ORFS: {}", kinds(&r.drc_kinds_orfs));
    let _ = writeln!(t, "\nnotes:");
    for (i, n) in notes.iter().enumerate() {
        let _ = writeln!(t, "[{}] {n}", i + 1);
    }
    let _ = writeln!(t, "\nover the whole comparison:");
    for c in &r.caveats {
        let _ = writeln!(t, "- {c}");
    }
    let mut why: Vec<String> = Vec::new();
    for row in &r.rows {
        for (side, c) in [("ours", &row.ours), ("ORFS", &row.orfs)] {
            if let Cell::Absent(w) = c {
                let line = format!("absent, {side}, {}: {w}", row.label);
                if !why.contains(&line) {
                    why.push(line);
                }
            }
        }
    }
    if !why.is_empty() {
        let _ = writeln!(t, "\nabsent:");
        for w in &why {
            let _ = writeln!(t, "- {w}");
        }
    }
    if !r.failed.is_empty() {
        let _ = writeln!(t, "\nfailed:");
        for f in &r.failed {
            let _ = writeln!(t, "- {f}");
        }
    }
    let _ = writeln!(
        t,
        "\nload average {} before, {} after; {}",
        r.loadavg_start, r.loadavg_end, r.machine.cpu_model
    );
    t
}

/// The clock period of a constraint text in the units of the kit, in ps. A file with no clock or
/// with clocks of different periods is an error: the report names one period.
pub(crate) fn period_ps(sdc: &str, kit: Kit) -> Result<f64> {
    let periods = crate::pulp::timing::periods(sdc)?;
    let Some(first) = periods.first().copied() else {
        bail!("the constraint file has no clock period");
    };
    if periods.iter().any(|p| (p - first).abs() > f64::EPSILON) {
        bail!("the constraint file has several clock periods: {periods:?}");
    }
    Ok(first * kit.time_unit_ns() * 1000.0)
}

/// The units of length of a DEF per micrometre (`UNITS DISTANCE MICRONS n`).
fn def_units(text: &str) -> Result<f64> {
    text.lines()
        .find_map(|l| {
            let w: Vec<&str> = l.split_whitespace().collect();
            match w.as_slice() {
                ["UNITS", "DISTANCE", "MICRONS", n, ..] => n.parse().ok(),
                _ => None,
            }
        })
        .context("the DEF has no UNITS DISTANCE MICRONS")
}

/// The last number after `key` on a line of `log`, with a trailing `.` or unit dropped.
fn last_after(log: &str, key: &str) -> Option<f64> {
    log.lines().rev().find_map(|l| {
        let rest = l.split(key).nth(1)?;
        rest.split_whitespace()
            .next()?
            .trim_end_matches('.')
            .parse()
            .ok()
    })
}

/// The first number after `key` on a line of `log`, with a trailing `.` dropped.
fn first_after(log: &str, key: &str) -> Option<f64> {
    log.lines().find_map(|l| {
        let rest = l.split(key).nth(1)?;
        rest.split_whitespace()
            .next()?
            .trim_end_matches('.')
            .parse()
            .ok()
    })
}

/// The sum of the numbers before `tail` on the lines of `log` that hold `tail` (`Inserted 5 hold
/// buffers`: `before` is `Inserted`, `tail` is `hold buffers`).
fn sum_counts(log: &str, before: &str, tail: &str) -> f64 {
    log.lines()
        .filter_map(|l| {
            let at = l.find(tail)?;
            let w: Vec<&str> = l[..at].split_whitespace().collect();
            match w.as_slice() {
                [.., b, n] if *b == before => n.parse::<f64>().ok(),
                _ => None,
            }
        })
        .sum()
}

/// The total overflow of the last congestion report of `OpenROAD`'s global router: the last
/// number of its last `Total` line (`Total  r  d  u%  h / v / total`).
pub(crate) fn grt_overflow(log: &str) -> Option<f64> {
    log.lines().rev().find_map(|l| {
        let w: Vec<&str> = l.split_whitespace().collect();
        (w.first() == Some(&"Total") && w.iter().filter(|x| **x == "/").count() == 2)
            .then(|| w.last()?.parse().ok())
            .flatten()
    })
}

/// The `SC_TIMING` line of the timing script of a tree: setup WNS and TNS, hold WNS and TNS, in
/// the unit of the library.
fn clock_timing(log: &str) -> Result<[f64; 4]> {
    let line = log
        .lines()
        .find_map(|l| l.strip_prefix("SC_TIMING "))
        .context("the timing script printed no SC_TIMING line")?;
    let v: Vec<f64> = line
        .split_whitespace()
        .map(str::parse)
        .collect::<std::result::Result<_, _>>()
        .with_context(|| format!("bad SC_TIMING line `{line}`"))?;
    <[f64; 4]>::try_from(v).map_err(|_| anyhow::anyhow!("bad SC_TIMING line `{line}`"))
}

/// The median latency of the clock with the most register pins among the `SC_IOLAT` lines
/// (`name pins median`), in the unit of the library. An error names every clock that has none.
fn io_latency(log: &str) -> Result<f64> {
    let mut best: Option<(u64, f64)> = None;
    let mut seen = Vec::new();
    for line in log.lines().filter_map(|l| l.strip_prefix("SC_IOLAT ")) {
        let w: Vec<&str> = line.split_whitespace().collect();
        let [name, pins, med] = w.as_slice() else {
            bail!("bad SC_IOLAT line `{line}`");
        };
        let pins: u64 = pins
            .parse()
            .with_context(|| format!("bad SC_IOLAT line `{line}`"))?;
        seen.push(format!("{name} ({pins} pins)"));
        if pins > 0 && best.is_none_or(|(n, _)| pins > n) {
            let med: f64 = med
                .parse()
                .with_context(|| format!("bad SC_IOLAT line `{line}`"))?;
            best = Some((pins, med));
        }
    }
    match best {
        Some((_, med)) => Ok(med),
        None if seen.is_empty() => {
            bail!(
                "the timing script printed no SC_IOLAT line (the design has no clock with a source)"
            )
        }
        None => bail!("no register clock pin on any clock: {}", seen.join(", ")),
    }
}

/// The numbers of the standalone `OpenSTA` script ([`sta_script`]), in the unit of the library.
fn sta_numbers(log: &str) -> Result<[f64; 5]> {
    let line = log
        .lines()
        .find_map(|l| l.strip_prefix("SC_STA "))
        .context("OpenSTA printed no SC_STA line")?;
    let v: Vec<f64> = line
        .split_whitespace()
        .map(str::parse)
        .collect::<std::result::Result<_, _>>()
        .with_context(|| format!("bad SC_STA line `{line}`"))?;
    <[f64; 5]>::try_from(v).map_err(|_| anyhow::anyhow!("bad SC_STA line `{line}`"))
}

/// The script that writes the netlist and the placement wire estimate of a routed DEF.
fn estimate_script(
    lefs: &[PathBuf],
    libertys: &[PathBuf],
    set_rc: &Path,
    def: &Path,
    verilog: &Path,
    spef: &Path,
) -> String {
    let mut t = String::new();
    for l in lefs {
        let _ = writeln!(t, "read_lef {{{}}}", l.display());
    }
    for l in libertys {
        let _ = writeln!(t, "read_liberty {{{}}}", l.display());
    }
    let _ = write!(
        t,
        "read_def {{{def}}}\nsource {{{rc}}}\nestimate_parasitics -placement -spef_file {{{spef}}}\nwrite_verilog {{{v}}}\n",
        def = def.display(),
        rc = set_rc.display(),
        spef = spef.display(),
        v = verilog.display(),
    );
    t
}

/// The script of the standalone `OpenSTA` on a netlist and a SPEF.
fn sta_script(libertys: &[PathBuf], verilog: &Path, top: &str, sdc: &Path, spef: &Path) -> String {
    let mut t = String::new();
    for l in libertys {
        let _ = writeln!(t, "read_liberty {{{}}}", l.display());
    }
    let _ = write!(
        t,
        "read_verilog {{{v}}}\nlink_design {top}\n{read}read_spef {{{spef}}}\n\
         {prop}{lat}\
         puts \"SC_STA [sta::time_sta_ui [sta::worst_slack_cmd max]] [sta::time_sta_ui [sta::total_negative_slack_cmd max]] [sta::endpoint_violation_count max] [sta::time_sta_ui [sta::worst_slack_cmd min]] [sta::time_sta_ui [sta::total_negative_slack_cmd min]]\"\n",
        v = verilog.display(),
        read = crate::cts_compare::io_read_sdc(sdc),
        prop = crate::cts_compare::IO_PROPAGATE_TCL,
        lat = crate::cts_compare::IO_LATENCY_TCL,
        spef = spef.display(),
    );
    t
}

/// What judges both sides.
struct Judge<'a> {
    exe: PathBuf,
    openroad: PathBuf,
    sta: PathBuf,
    sc: PathBuf,
    lefs: Vec<PathBuf>,
    libertys: Vec<PathBuf>,
    sclibs: Vec<PathBuf>,
    set_rc: PathBuf,
    sdc: PathBuf,
    top: &'a str,
    threads: u32,
    /// Nanoseconds per library time unit, times 1000: ps per library unit.
    ps_per_unit: f64,
    /// The knobs of `cts.adopt`; `None` on a kit without clock tree data.
    cts_knobs: Option<String>,
}

/// The first line of an error, at most 300 characters: the logs hold the rest.
fn short(e: &anyhow::Error) -> String {
    format!("{e:#}")
        .lines()
        .next()
        .unwrap_or("")
        .chars()
        .take(300)
        .collect()
}

/// Marks `keys` failed for `what` and names it once in `failed`.
fn put(
    f: &mut Facts,
    failed: &mut Vec<String>,
    side: &str,
    keys: &[&str],
    what: &str,
    e: &anyhow::Error,
) {
    let why = format!("{side}, {what}: {}", short(e));
    if !failed.contains(&why) {
        failed.push(why.clone());
    }
    for k in keys {
        f.insert((*k).to_owned(), Cell::Failed(why.clone()));
    }
}

fn val(f: &mut Facts, k: &str, v: f64) {
    f.insert(k.to_owned(), Cell::Value(v));
}

impl Judge<'_> {
    /// The clock tree of a post-CTS DEF by `OpenSTA`.
    fn clock(&self, work: &Path, def: &Path, f: &mut Facts) -> Result<()> {
        let files = crate::cts_compare::OrFiles {
            lefs: self.lefs.clone(),
            libertys: self.libertys.clone(),
            set_rc: self.set_rc.clone(),
            time_unit_ns: self.ps_per_unit / 1000.0,
        };
        let lat = work.join("latency.txt");
        let (_, text) = crate::route_detailed::openroad(
            &self.openroad,
            work,
            "cts-eval",
            &crate::cts_compare::or_eval_io(&files, def, &self.sdc, &lat, true),
        )?;
        let (_, lo, hi, _, _, _) = crate::cts_compare::arrivals(
            &std::fs::read_to_string(&lat).with_context(|| lat.display().to_string())?,
        )?;
        val(f, "cts_latency_min", lo * self.ps_per_unit);
        val(f, "cts_latency_max", hi * self.ps_per_unit);
        val(f, "cts_skew", (hi - lo) * self.ps_per_unit);
        let pair = crate::cts_compare::pair_skew(&text, "setup")
            .context("report_clock_skew gave no setup skew")?;
        val(f, "cts_pair_skew", pair * self.ps_per_unit);
        let keys = [
            "cts_setup_wns",
            "cts_setup_tns",
            "cts_hold_wns",
            "cts_hold_tns",
        ];
        for (key, x) in keys.into_iter().zip(clock_timing(&text)?) {
            val(f, key, x * self.ps_per_unit);
        }
        // A failed latency leaves the other rows as they are.
        match io_latency(&text) {
            Ok(x) => val(f, "io_latency", x * self.ps_per_unit),
            Err(e) => {
                f.insert(
                    "io_latency".to_owned(),
                    Cell::Failed(format!("I/O latency: {}", short(&e))),
                );
            }
        }
        Ok(())
    }

    /// The clock repeaters of a DEF whose tree `sc` adopts.
    fn adopted_buffers(&self, work: &Path, def: &Path, f: &mut Facts) -> Result<()> {
        let knobs = self
            .cts_knobs
            .as_ref()
            .context("the kit has no clock tree data")?;
        let read = crate::cts_compare::read_steps(&self.sclibs, def, &self.sdc)?;
        let (_, text) = crate::cts_compare::run_sc(
            &self.exe,
            &self.sc,
            work,
            "adopt",
            &crate::cts_compare::adopt_flow(knobs, &read)?,
            self.threads,
            (DEFAULT_STAGE_TIMEOUT_S, DEFAULT_STAGE_CAP_GIB),
            true,
        )?;
        let (buffers, _, _, _) = crate::cts_compare::adopted(&text)?;
        val(f, "cts_buffers", buffers as f64);
        Ok(())
    }

    /// `drt::check_drc` (confirmed markers), the wire and the vias of a routed DEF.
    fn routed(&self, work: &Path, def: &Path, f: &mut Facts) -> Result<BTreeMap<String, u64>> {
        let liberty = self
            .libertys
            .first()
            .context("the kit has no Liberty file")?;
        let cmp = crate::drc_compare::compare_def(
            &self.openroad,
            &self.lefs,
            liberty,
            def,
            self.threads,
            work,
            "check",
        )?;
        let kinds = crate::drc_tiles::per_kind(&cmp.confirmed);
        val(f, "drt_check_drc", cmp.confirmed.len() as f64);
        let mut t = String::new();
        for l in &self.lefs {
            let _ = writeln!(t, "read_lef {{{}}}", l.display());
        }
        let _ = writeln!(
            t,
            "read_def {{{}}}\nreport_wire_length -detailed_route -summary",
            def.display()
        );
        let (_, log) = crate::route_detailed::openroad(&self.openroad, work, "wire", &t)?;
        let mut wire = 0.0;
        for v in crate::def_roundtrip::layer_lengths(&log)?.values() {
            wire += v
                .parse::<f64>()
                .with_context(|| format!("bad length {v}"))?;
        }
        val(f, "drt_wire", wire);
        let text = std::fs::read_to_string(def)?;
        let vias: usize = crate::def_roundtrip::parse_nets(&text)?
            .values()
            .map(|n| n.vias.len())
            .sum();
        val(f, "drt_vias", vias as f64);
        Ok(kinds)
    }

    /// `OpenSTA` on the netlist of a routed DEF, with the placement estimate of `OpenROAD`.
    fn timing(&self, work: &Path, def: &Path, f: &mut Facts) -> Result<()> {
        let (v, spef) = (work.join("final.v"), work.join("final.spef"));
        crate::route_detailed::openroad(
            &self.openroad,
            work,
            "estimate",
            &estimate_script(&self.lefs, &self.libertys, &self.set_rc, def, &v, &spef),
        )?;
        let tcl = work.join("sta.tcl");
        std::fs::write(
            &tcl,
            sta_script(&self.libertys, &v, self.top, &self.sdc, &spef),
        )?;
        let argv = [
            self.sta.display().to_string(),
            "-no_init".to_owned(),
            "-no_splash".to_owned(),
            "-exit".to_owned(),
            tcl.display().to_string(),
        ];
        let (_, log) = crate::route_detailed::run_tool(work, "sta", &argv)?;
        let [wns, tns, n, hold, hold_tns] = sta_numbers(&log)?;
        val(f, "sta_wns", wns * self.ps_per_unit);
        val(f, "sta_tns", tns * self.ps_per_unit);
        val(f, "sta_violators", n);
        val(f, "sta_hold_wns", hold * self.ps_per_unit);
        val(f, "sta_hold_tns", hold_tns * self.ps_per_unit);
        Ok(())
    }
}

/// The numbers of our side that come from the row of the flow, in the units of the table.
fn ours_from_row(row: &pnr::Row, units: f64) -> Facts {
    let mut f = Facts::new();
    // A number of the row is named by its field, not by the step that writes it: the steps of
    // the flow change, the fields stay.
    let why = |field: &str| {
        Cell::Failed(format!(
            "ours: the row has no `{field}` (failed step: {})",
            row.failed_step.as_deref().unwrap_or("none")
        ))
    };
    let opt = |f: &mut Facts, k: &str, field: &str, v: Option<f64>| {
        f.insert(k.to_owned(), v.map_or_else(|| why(field), Cell::Value));
    };
    opt(
        &mut f,
        "place_hpwl",
        "hpwl_after_repair_dbu",
        row.hpwl_after_repair_dbu.map(|v| v / units),
    );
    opt(
        &mut f,
        "cts_buffers",
        "cts.buffers",
        row.cts.as_ref().map(|c| c.buffers as f64),
    );
    opt(
        &mut f,
        "grt_wire",
        "route.run_wirelength_um",
        row.route.as_ref().map(|r| r.run_wirelength_um),
    );
    opt(
        &mut f,
        "grt_vias",
        "route.vias",
        row.route.as_ref().map(|r| r.vias as f64),
    );
    let d = row.detailed.as_ref();
    opt(
        &mut f,
        "drt_own",
        "detailed.violations",
        d.map(|d| d.violations as f64),
    );
    opt(
        &mut f,
        "drt_first",
        "detailed.violations",
        d.map(|d| d.violations as f64),
    );
    opt(
        &mut f,
        "drt_opens",
        "detailed.opens",
        d.map(|d| d.opens as f64),
    );
    opt(
        &mut f,
        "hold_buffers",
        "timing_hold.hold.buffers_inserted",
        row.outputs
            .get("timing_hold")
            .and_then(|o| o.get("hold")?.get("buffers_inserted")?.as_f64()),
    );
    let steps: Vec<&serde_json::Value> = pnr::TIMING_STEPS
        .iter()
        .filter_map(|s| row.outputs.get(*s))
        .collect();
    let resized = (!steps.is_empty()).then(|| {
        steps
            .iter()
            .map(|o| {
                let own: f64 = ["upsized", "downsized"]
                    .iter()
                    .filter_map(|k| o.get(*k)?.as_f64())
                    .sum();
                own + o
                    .get("hold")
                    .and_then(|h| h.get("cells_resized")?.as_f64())
                    .unwrap_or(0.0)
            })
            .sum::<f64>()
    });
    opt(
        &mut f,
        "resized",
        "the timing steps (upsized, downsized, hold cells resized)",
        resized,
    );
    for (k, w) in [
        ("rcx_wns", "we have no extraction"),
        ("rcx_tns", "we have no extraction"),
        ("rcx_hold_wns", "we have no extraction"),
    ] {
        f.insert(k.to_owned(), Cell::Absent(w.to_owned()));
    }
    f
}

/// The cost per stage of our flow, from the kept run.
fn ours_costs(row: &pnr::Row) -> Result<Vec<(String, Cost)>> {
    let mut out = Vec::new();
    if let Some(run) = row.runs.last() {
        for s in &run.steps {
            let Some(stage) = our_stage(&s.step) else {
                bail!(
                    "the step `{}` belongs to no stage of the comparison",
                    s.step
                );
            };
            add_cost(
                &mut out,
                stage,
                s.wall_s,
                s.cpu_s,
                s.max_rss_mib,
                s.loadavg.as_deref().unwrap_or(""),
            );
        }
    }
    Ok(out)
}

/// The numbers of the logs of a run of ORFS: the steps after detailed placement, as the log of each
/// stage reports them. A log that is missing or has no such line leaves a failed cell.
fn orfs_from_logs(logs: &Path, f: &mut Facts) {
    let read = |name: &str| std::fs::read_to_string(logs.join(name)).ok();
    let fail = |what: &str| Cell::Failed(format!("ORFS: {what}"));
    let cts = read("4_1_cts.log");
    let grt = read("5_1_grt.log");
    let drt = read("5_2_route.log");
    let mut one = |k: &str, log: &Option<String>, name: &str, get: &dyn Fn(&str) -> Option<f64>| {
        let cell = match log {
            None => fail(&format!("no log {name}")),
            Some(t) => get(t).map_or_else(|| fail(&format!("{name} has no `{k}`")), Cell::Value),
        };
        f.insert(k.to_owned(), cell);
    };
    one("hold_buffers", &cts, "4_1_cts.log", &|t| {
        Some(sum_counts(t, "Inserted", "hold buffers"))
    });
    one("grt_wire", &grt, "5_1_grt.log", &|t| {
        last_after(t, "Total wirelength:")
    });
    one("grt_vias", &grt, "5_1_grt.log", &|t| {
        last_after(t, "Final number of vias:")
    });
    one("grt_overflow", &grt, "5_1_grt.log", &grt_overflow);
    one("drt_own", &drt, "5_2_route.log", &|t| {
        last_after(t, "Number of violations =")
    });
    one("drt_first", &drt, "5_2_route.log", &|t| {
        first_after(t, "Number of violations =")
    });
    let resized: f64 = [
        "3_3_place_gp.log",
        "3_4_place_resized.log",
        "4_1_cts.log",
        "5_1_grt.log",
    ]
    .iter()
    .filter_map(|n| read(n))
    .map(|t| sum_counts(&t, "Resized", "instances"))
    .sum();
    f.insert("resized".to_owned(), Cell::Value(resized));
    f.insert(
        "drt_opens".to_owned(),
        Cell::Absent("ORFS reports no count of open nets".to_owned()),
    );
}

/// The extracted timing of the final report of ORFS (`logs/.../6_report.json`), in ps.
fn orfs_extracted(json: &str, ps_per_unit: f64, f: &mut Facts) -> Result<()> {
    let v: serde_json::Value = serde_json::from_str(json).context("6_report.json")?;
    for (k, name) in [
        ("rcx_wns", "finish__timing__setup__ws"),
        ("rcx_tns", "finish__timing__setup__tns"),
        ("rcx_hold_wns", "finish__timing__hold__ws"),
    ] {
        let x = v[name]
            .as_f64()
            .with_context(|| format!("6_report.json has no `{name}`"))?;
        val(f, k, x * ps_per_unit);
    }
    Ok(())
}

/// The ORFS databases kept as DEFs for `bench stage-timing`.
const STAGE_DEFS: [(&str, &str); 3] = [
    ("3_3_place_gp.odb", "stage-gp.def"),
    ("3_5_place_dp.odb", "stage-dp.def"),
    ("4_1_cts.odb", "stage-cts.def"),
];

/// Writes the stage DEFs into `side_dir`, each after removing an older file of the same name.
/// A failure is a note: these files are not part of the record or of the reuse of a side.
fn export_stage_defs(run: &FullRun, side_dir: &Path) {
    for (odb, name) in STAGE_DEFS {
        let def = side_dir.join(name);
        let _ = std::fs::remove_file(&def);
        if let Err(e) = run.run.export(
            &run.openroad,
            &run.results.join(odb),
            &def,
            name.trim_end_matches(".def"),
        ) {
            println!("note: no ORFS {name}: {}", short(&e));
        }
    }
}

/// Runs ORFS from the RTL and judges its result, or reads the kept side of the same key.
#[allow(clippy::too_many_lines, reason = "the stages of one side in order")]
fn orfs_side(
    root: &Path,
    o: &Options,
    job: &mut FullJob,
    judge: &Judge,
    areas: &crate::synth_area::LibCells,
    key: &str,
) -> Result<(OrfsSide, bool)> {
    let side_file = job.out.join(ORFS_SIDE);
    if !o.fresh
        && let Ok(text) = std::fs::read_to_string(&side_file)
    {
        let side: OrfsSide =
            serde_json::from_str(&text).with_context(|| format!("bad {}", side_file.display()))?;
        if side.key == key && side.failed.is_empty() {
            let side_dir = job.out.join("judge");
            if STAGE_DEFS.iter().any(|(_, n)| !side_dir.join(n).is_file()) {
                // The stages are kept: this runs none of them.
                match job.run(root, false) {
                    Ok(run) => export_stage_defs(&run, &side_dir),
                    Err(e) => println!("note: no ORFS stage DEFs: {}", short(&e)),
                }
            }
            return Ok((side, true));
        }
    }
    let run: FullRun = job.run(root, o.fresh)?;
    let mut f = Facts::new();
    let mut failed = Vec::new();
    let mut costs = Vec::new();
    for s in &run.stages {
        add_stage_cost(&mut costs, s.name, &s.measured, &s.load);
    }
    if let Some((stage, why)) = &run.failed {
        failed.push(format!("ORFS: stage {stage} did not finish: {why}"));
    }
    let side_dir = job.out.join("judge");
    std::fs::create_dir_all(&side_dir)?;
    // Synthesis.
    match std::fs::read_to_string(run.results.join("1_2_yosys.v"))
        .context("no 1_2_yosys.v")
        .and_then(|t| crate::synth_area::design_totals(&t, areas))
    {
        Ok(t) => {
            val(&mut f, "synth_cells", t.cells as f64);
            val(&mut f, "synth_area", t.area);
        }
        Err(e) => put(
            &mut f,
            &mut failed,
            "ORFS",
            &["synth_cells", "synth_area"],
            "synthesis netlist",
            &e,
        ),
    }
    // Placement: the same wirelength procedure as the ORFS comparison of placement.
    let placed = side_dir.join("placed.def");
    match run
        .run
        .export(
            &run.openroad,
            &run.results.join("3_place.odb"),
            &placed,
            "placed",
        )
        .and_then(|(_, h)| Ok(h / def_units(&std::fs::read_to_string(&placed)?)?))
    {
        Ok(h) => val(&mut f, "place_hpwl", h),
        Err(e) => put(
            &mut f,
            &mut failed,
            "ORFS",
            &["place_hpwl"],
            "placement",
            &e,
        ),
    }
    export_stage_defs(&run, &side_dir);
    // The clock tree, by the same timer and the same adoption as ours.
    let cts_def = side_dir.join("cts.def");
    let cts_keys = CLOCK_KEYS
        .iter()
        .copied()
        .chain(["cts_buffers"])
        .collect::<Vec<_>>();
    match run.run.export(
        &run.openroad,
        &run.results.join("4_cts.odb"),
        &cts_def,
        "cts",
    ) {
        Ok(_) => {
            if let Err(e) = judge.clock(&side_dir, &cts_def, &mut f) {
                put(&mut f, &mut failed, "ORFS", &CLOCK_KEYS, "clock timing", &e);
            }
            if let Err(e) = judge.adopted_buffers(&side_dir, &cts_def, &mut f) {
                put(
                    &mut f,
                    &mut failed,
                    "ORFS",
                    &cts_keys[CLOCK_KEYS.len()..],
                    "cts.adopt",
                    &e,
                );
            }
        }
        Err(e) => put(&mut f, &mut failed, "ORFS", &cts_keys, "post-CTS DEF", &e),
    }
    orfs_from_logs(&run.orfs_logs, &mut f);
    // The routed DEF, before fill.
    let routed = side_dir.join("routed.def");
    let mut drc_kinds = BTreeMap::new();
    let route_keys = ["drt_wire", "drt_vias", "drt_check_drc"];
    let sta_keys = STA_KEYS;
    match run.run.export(
        &run.openroad,
        &run.results.join("5_2_route.odb"),
        &routed,
        "routed",
    ) {
        Ok(_) => {
            match judge.routed(&side_dir, &routed, &mut f) {
                Ok(k) => drc_kinds = k,
                Err(e) => put(&mut f, &mut failed, "ORFS", &route_keys, "routed DEF", &e),
            }
            if let Err(e) = judge.timing(&side_dir, &routed, &mut f) {
                put(&mut f, &mut failed, "ORFS", &sta_keys, "OpenSTA", &e);
            }
        }
        Err(e) => {
            put(&mut f, &mut failed, "ORFS", &route_keys, "routed DEF", &e);
            put(&mut f, &mut failed, "ORFS", &sta_keys, "OpenSTA", &e);
        }
    }
    let rcx_keys = ["rcx_wns", "rcx_tns", "rcx_hold_wns"];
    match std::fs::read_to_string(run.orfs_logs.join("6_report.json"))
        .context("no 6_report.json")
        .and_then(|t| orfs_extracted(&t, judge.ps_per_unit, &mut f))
    {
        Ok(()) => {}
        Err(e) => put(&mut f, &mut failed, "ORFS", &rcx_keys, "final report", &e),
    }
    let side = OrfsSide {
        key: key.to_owned(),
        facts: f,
        costs,
        drc_kinds,
        failed,
        dir: job.out.display().to_string(),
    };
    std::fs::write(&side_file, serde_json::to_string_pretty(&side)? + "\n")?;
    Ok((side, false))
}

/// Adds one ORFS stage.
fn add_stage_cost(costs: &mut Vec<(String, Cost)>, name: &str, m: &Measured, load: &str) {
    add_cost(
        costs,
        orfs_stage(name),
        m.wall_s,
        m.cpu_s,
        m.max_rss_kib / 1024,
        load,
    );
}

/// The key of a run of ORFS: the pinned flow scripts (`SC_ORFS`, whose path holds their hash),
/// the configuration (with the paths of the pinned tools and sources, which hold theirs) without
/// the folders of this run, and the constraint text.
fn orfs_key(orfs: &Path, config_text: &str, sdc_text: &str) -> String {
    orfs_key_stamped(orfs, config_text, sdc_text, &judge_stamp())
}

/// What the judge of the numbers of a side is: the keys of [`SPECS`] and the texts of its Tcl
/// scripts. A side kept with another stamp is judged again.
fn judge_stamp() -> String {
    let keys: Vec<&str> = SPECS.iter().map(|s| s.key).collect();
    judge_stamp_of(
        &keys,
        &[
            crate::cts_compare::IO_RECORD_TCL,
            crate::cts_compare::IO_PROPAGATE_TCL,
            crate::cts_compare::IO_LATENCY_TCL,
            crate::cts_compare::TIMING_LINE,
        ],
    )
}

/// The stamp of a list of row keys and script texts.
fn judge_stamp_of(keys: &[&str], scripts: &[&str]) -> String {
    let mut t = keys.join(",");
    for s in scripts {
        t.push('\n');
        t.push_str(s);
    }
    crate::place_eval::sha256_hex(t.as_bytes())[..16].to_owned()
}

fn orfs_key_stamped(orfs: &Path, config_text: &str, sdc_text: &str, stamp: &str) -> String {
    let mut t = format!("{}\njudge {stamp}\n", orfs.display());
    for l in config_text.lines() {
        if l.starts_with("export WORK_HOME") || l.starts_with("export SDC_FILE") {
            continue;
        }
        t.push_str(l);
        t.push('\n');
    }
    t.push_str(sdc_text);
    crate::place_eval::sha256_hex(t.as_bytes())[..16].to_owned()
}

/// Runs the comparison and writes the record; returns its path.
///
/// # Errors
/// A bad option, a missing tool or input. A step that fails is not an error: it is named in the
/// record and in the table.
#[allow(
    clippy::too_many_lines,
    reason = "the two sides and the report in order"
)]
pub(crate) fn run(root: &Path, o: &Options) -> Result<PathBuf> {
    let pkg = crate::pulp::package()?;
    let manifest = Manifest::parse(&read(&root.join(MANIFEST))?)?;
    let Some(v) = manifest.variant.iter().find(|v| v.id == o.variant) else {
        bail!("no variant `{}` in {MANIFEST}", o.variant);
    };
    let openroad = crate::reference::binary("OpenROAD", "SC_OPENROAD", "bin/openroad")?;
    let sta = crate::reference::binary("OpenSTA", "SC_OPENSTA", "bin/sta")?;
    crate::reference::binary("Yosys", "SC_YOSYS", "bin/yosys")?;
    let orfs = std::env::var_os("SC_ORFS")
        .map(PathBuf::from)
        .context("SC_ORFS is not set (run inside `nix develop .#ref`)")?;
    let dir_of_results = if o.record {
        crate::benchmarks::require_recordable(root)?;
        root.join(RESULTS_DIR)
    } else {
        root.join(SCRATCH_DIR)
    };
    let loadavg_start = load_average();
    let mut failed = Vec::new();

    // Our flow.
    let logs = pnr::run(
        root,
        &pnr::Options {
            corpus: crate::pulp::set::Corpus::Pulp,
            variants: vec![o.variant.clone()],
            max_cells: u64::MAX,
            max_size: "no limit".to_owned(),
            cpu_limit_s: Some(o.cpu_limit_s.unwrap_or(DEFAULT_CPU_LIMIT_S)),
            mem_cap_mib: None,
            jobs: 1,
            dry: false,
            record: false,
            kit: o.kit,
            threads: o.threads,
            compare: false,
            extra_sets: Vec::new(),
            stop_after: None,
            front: pnr::FrontMode::Off,
            flow: pnr::Flow::Ours,
            keep_steps: o.keep_steps.clone(),
            period_ps: None,
            macro_def: None,
            macro_placer: None,
            timing_steps: pnr::TIMING_STEPS.map(str::to_owned).to_vec(),
            summary: None,
        },
    )?;
    let row: pnr::Row = serde_json::from_str(
        std::fs::read_to_string(logs.join("rows.jsonl"))?
            .lines()
            .next()
            .context("the flow wrote no row")?,
    )?;
    if let Some(step) = &row.failed_step {
        failed.push(format!(
            "ours: step {step}: {}",
            row.first_error.as_deref().unwrap_or("no message")
        ));
    }
    let ours_dir = logs.join(&o.variant);
    // The period of the file the flow read: both flows read this text.
    let flow_sdc = ours_dir.join(pnr::KEPT_SDC);
    let sdc_text = read(&flow_sdc)?;
    let period = period_ps(&sdc_text, o.kit)?;
    // The period the flow recorded for the variant is the one of the file both flows read.
    if let Some(p) = row.clock_period_ps
        && (f64::from(u32::try_from(p).unwrap_or(u32::MAX)) - period).abs() > 0.5
    {
        bail!("the flow recorded a period of {p} ps, but its constraint file has {period} ps");
    }
    let sc = crate::ref_designs::sc_binary(root)?;
    let kit = crate::pulp::kit::prepare(root, o.kit, &sc)?;
    let areas = crate::synth_area::liberty_files_cells(&kit.libertys)?;
    let (platform, lefs) = crate::place_eval::platform_files(o.kit);
    let pdir = orfs.join("flow/platforms").join(platform);
    let config_text = read(&root.join(crate::ref_synth::CONFIG))?;
    let judge = Judge {
        exe: std::env::current_exe().context("the xtask binary")?,
        openroad: openroad.clone(),
        sta,
        sc,
        lefs: lefs.iter().map(|l| pdir.join(l)).collect(),
        libertys: kit.libertys.clone(),
        sclibs: kit.sclibs.clone(),
        set_rc: pdir.join("setRC.tcl"),
        sdc: flow_sdc.clone(),
        top: &v.top,
        threads: o.threads,
        ps_per_unit: o.kit.time_unit_ns() * 1000.0,
        cts_knobs: crate::pulp::kit::cts_kit(&config_text, o.kit)?
            .as_ref()
            .map(crate::cts_compare::adopt_knobs)
            .transpose()?,
    };

    // The numbers of our side by the external measures.
    let judge_dir = std::path::absolute(ours_dir.join("judge"))?;
    std::fs::create_dir_all(&judge_dir)?;
    let placed = std::path::absolute(ours_dir.join(pnr::KEPT_DEF))?;
    let routed = std::path::absolute(ours_dir.join(pnr::KEPT_ROUTED_DEF))?;
    let units = read(&placed).and_then(|t| def_units(&t)).unwrap_or(1000.0);
    let mut ours = ours_from_row(&row, units);
    match read(&ours_dir.join(pnr::KEPT_NETLIST))
        .and_then(|t| crate::synth_area::design_totals(&t, &areas))
    {
        Ok(t) => {
            val(&mut ours, "synth_cells", t.cells as f64);
            val(&mut ours, "synth_area", t.area);
        }
        Err(e) => put(
            &mut ours,
            &mut failed,
            "ours",
            &["synth_cells", "synth_area"],
            "netlist",
            &e,
        ),
    }
    if let Err(e) = judge.clock(&judge_dir, &placed, &mut ours) {
        put(
            &mut ours,
            &mut failed,
            "ours",
            &CLOCK_KEYS,
            "clock timing",
            &e,
        );
    }
    let mut drc_kinds_ours = BTreeMap::new();
    match judge.routed(&judge_dir, &routed, &mut ours) {
        Ok(k) => drc_kinds_ours = k,
        Err(e) => put(
            &mut ours,
            &mut failed,
            "ours",
            &["drt_wire", "drt_vias", "drt_check_drc"],
            "routed DEF",
            &e,
        ),
    }
    if let Err(e) = judge.timing(&judge_dir, &routed, &mut ours) {
        put(&mut ours, &mut failed, "ours", &STA_KEYS, "OpenSTA", &e);
    }
    let map = ours_dir.join(pnr::KEPT_ROUTE_MAP);
    match read(&map).and_then(|t| crate::route_eval::our_track_overflow(&t)) {
        Ok((tracks, _)) => val(&mut ours, "grt_overflow", tracks),
        Err(e) => put(
            &mut ours,
            &mut failed,
            "ours",
            &["grt_overflow"],
            "route map",
            &e,
        ),
    }

    // ORFS, from the same RTL and the same constraint text.
    let (family, name) = o
        .variant
        .split_once('.')
        .context("the variant id is not design.variant")?;
    let vdir = pkg.join(family).join("variants").join(name);
    let list = crate::pulp::filelist::parse(&read(&vdir.join("filelist.f"))?, &vdir)?;
    let mut slang_args: Vec<String> = crate::pulp::slang_args::PACKAGE_ARGS
        .iter()
        .filter(|s| !ORFS_SLANG_ARGS.contains(s))
        .map(|s| (*s).to_owned())
        .collect();
    slang_args.extend(v.slang_args.iter().cloned());
    let mut job = FullJob {
        kit: match o.kit {
            Kit::Sky130 => crate::ref_pnr::Kit::Sky130,
            Kit::Asap7 => crate::ref_pnr::Kit::Asap7,
        },
        top: v.top.clone(),
        rtl: RtlSources {
            files: list.sources.clone(),
            include_dirs: list.include_dirs.clone(),
            defines: list.defines.clone(),
            slang_args,
        },
        sdc: flow_sdc.clone(),
        utilisation: pnr::FLOORPLAN_UTILISATION,
        aspect_ratio: pnr::FLOORPLAN_ASPECT_RATIO,
        core_margin_um: pnr::FLOORPLAN_CORE_MARGIN_UM,
        threads: o.threads,
        out: PathBuf::new(),
        timeout_s: o.timeout_s.unwrap_or(DEFAULT_STAGE_TIMEOUT_S),
        mem_cap_gib: o.mem_cap_gib.unwrap_or(DEFAULT_STAGE_CAP_GIB),
        stop_after: None,
    };
    let key = orfs_key(&orfs, &job.config_text(root)?, &sdc_text);
    job.out = std::path::absolute(
        root.join("out/flow-compare/orfs")
            .join(&o.variant)
            .join(kit_name(o.kit))
            .join(&key),
    )?;
    std::fs::create_dir_all(&job.out)?;
    let kept_sdc = job.out.join("flow.sdc");
    std::fs::write(&kept_sdc, &sdc_text)?;
    job.sdc = kept_sdc;
    let (orfs_numbers, reused) = orfs_side(root, o, &mut job, &judge, &areas, &key)?;
    failed.extend(orfs_numbers.failed.iter().cloned());

    #[allow(
        clippy::disallowed_methods,
        reason = "the stamp of the record names when it ran; no result reads it"
    )]
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let (commit, dirty) = pnr::source_state(|args| git(root, args));
    let target_id = format!("flow-compare-{}", kit_name(o.kit));
    let record = Record {
        schema_version: SCHEMA_VERSION,
        id: format!("{}-{}", utc_stamp(secs), o.variant),
        target_id: target_id.clone(),
        design_id: format!("pulp/{}", o.variant),
        top: v.top.clone(),
        kit: kit_name(o.kit).to_owned(),
        period_ps: period,
        period_source: row.period_source.clone(),
        sdc: flow_sdc.display().to_string(),
        siliconcraft_commit: commit,
        siliconcraft_dirty: dirty,
        flake_lock_sha256: crate::place_eval::sha256_hex(
            &std::fs::read(root.join("flake.lock")).unwrap_or_default(),
        ),
        orfs_version: crate::ref_pnr::orfs_version(root),
        openroad_version: crate::ref_pnr::openroad_version(root),
        threads: o.threads,
        machine: machine(),
        orfs_key: key,
        orfs_reused: reused,
        rows: rows(&ours, &orfs_numbers.facts),
        stages: stage_costs(&ours_costs(&row)?, &orfs_numbers.costs),
        drc_kinds_ours,
        drc_kinds_orfs: orfs_numbers.drc_kinds.clone(),
        caveats: CAVEATS.iter().map(|c| (*c).to_owned()).collect(),
        failed,
        loadavg_start,
        loadavg_end: load_average(),
    };
    print!("\n{}", table(&record));
    let text = serde_json::to_string_pretty(&record)? + "\n";
    let path = write_new(&dir_of_results, &target_id, &record.id, &text)?;
    println!(
        "wrote {}",
        path.strip_prefix(root).unwrap_or(&path).display()
    );
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cost(wall_s: f64, load: &str) -> Cost {
        Cost {
            wall_s,
            cpu_s: wall_s * 2.0,
            max_rss_mib: 10,
            load: load.to_owned(),
        }
    }

    fn record(ours: &Facts, orfs: &Facts) -> Record {
        Record {
            schema_version: SCHEMA_VERSION,
            id: "id".into(),
            target_id: "flow-compare-sky130".into(),
            design_id: "pulp/ibex.minimal".into(),
            top: "ibex_minimal_synth".into(),
            kit: "sky130".into(),
            period_ps: 8000.0,
            period_source: Some("v0: test".into()),
            sdc: "flow.sdc".into(),
            siliconcraft_commit: "abc".into(),
            siliconcraft_dirty: false,
            flake_lock_sha256: "00".into(),
            orfs_version: "d4559fc".into(),
            openroad_version: "6556255".into(),
            threads: 8,
            machine: Machine {
                host_id: "h".into(),
                cpu_model: "cpu".into(),
                cores: 8,
                mem_total_mib: 1,
                kernel: "k".into(),
            },
            orfs_key: "key".into(),
            orfs_reused: false,
            rows: rows(ours, orfs),
            stages: stage_costs(
                &[("synth".to_owned(), cost(1.0, "1 2 3"))],
                &[
                    ("synth".to_owned(), cost(2.0, "4 5 6")),
                    ("finish".to_owned(), cost(3.0, "7 8 9")),
                ],
            ),
            drc_kinds_ours: BTreeMap::from([("Metal Spacing".to_owned(), 3)]),
            drc_kinds_orfs: BTreeMap::new(),
            caveats: CAVEATS.iter().map(|c| (*c).to_owned()).collect(),
            failed: vec!["ours: step droute: RTE0022".to_owned()],
            loadavg_start: "1".into(),
            loadavg_end: "2".into(),
        }
    }

    #[test]
    fn every_row_states_how_far_it_is_like_for_like() {
        for s in SPECS {
            assert!(s.note.len() > 20, "{}", s.key);
            assert!(
                STAGES.contains(&s.stage) || s.stage == "timing",
                "{}: stage {}",
                s.key,
                s.stage
            );
        }
        // The differences the owner named, each stated in the record.
        let all: String = CAVEATS.join(" ");
        for phrase in [
            "no gate sizing",
            "estimated wires",
            "no extraction",
            "iterates detailed routing",
        ] {
            assert!(all.contains(phrase), "{phrase}");
        }
        let keys: std::collections::BTreeSet<&str> = SPECS.iter().map(|s| s.key).collect();
        assert_eq!(keys.len(), SPECS.len(), "a key is used twice");
    }

    #[test]
    fn a_step_a_tool_does_not_do_is_absent_not_zero() {
        let row = pnr::Row::failed_for_test("droute");
        let ours = ours_from_row(&row, 1000.0);
        let orfs = Facts::from([("rcx_wns".to_owned(), Cell::Value(7.0))]);
        let r = record(&ours, &orfs);
        let rcx = r.rows.iter().find(|x| x.key == "rcx_wns").unwrap();
        assert_eq!(rcx.ours, Cell::Absent("we have no extraction".to_owned()));
        assert_eq!(rcx.orfs, Cell::Value(7.0));
        let t = table(&r);
        let line = t
            .lines()
            .find(|l| l.contains("setup WNS, extracted"))
            .unwrap_or_else(|| panic!("{t}"));
        assert!(line.contains("absent"), "{line}");
        assert!(!line.contains(" 0 "), "{line}");
        assert!(
            t.contains("absent, ours, setup WNS, extracted: we have no extraction"),
            "{t}"
        );
        // A stage one flow does not have has no cost, and no zero either.
        let finish = t.lines().find(|l| l.starts_with("finish")).unwrap();
        assert!(finish.contains("absent"), "{finish}");
    }

    #[test]
    fn the_resized_cells_of_ours_are_the_sum_of_the_timing_steps() {
        let mut row = pnr::Row::failed_for_test("droute");
        let none = ours_from_row(&row, 1000.0);
        assert!(matches!(none.get("resized"), Some(Cell::Failed(_))));
        row.outputs.insert(
            "timing_gp".into(),
            serde_json::json!({"upsized": 10, "downsized": 2}),
        );
        row.outputs.insert(
            "timing_hold".into(),
            serde_json::json!({"upsized": 0, "downsized": 0, "hold": {"cells_resized": 3}}),
        );
        let ours = ours_from_row(&row, 1000.0);
        assert_eq!(ours.get("resized"), Some(&Cell::Value(15.0)));
    }

    #[test]
    fn a_failed_io_latency_names_the_clocks_and_keeps_the_other_figures() {
        let log = "SC_IOLAT a 0 0\nSC_IOLAT b 12 1.5\nSC_IOLAT c 40 2.5\n";
        assert_eq!(io_latency(log).unwrap(), 2.5);
        let e = io_latency("SC_IOLAT a 0 0\nSC_IOLAT b 0 0\n").unwrap_err();
        assert!(e.to_string().contains("a (0 pins), b (0 pins)"), "{e}");
        assert!(io_latency("SC_IOLAT a x 1\n").is_err());
    }

    #[test]
    fn a_side_kept_by_another_judge_is_not_reused() {
        let o = Path::new("/nix/orfs-1");
        let keys = ["a", "b"];
        let base = judge_stamp_of(&keys, &["script"]);
        assert_ne!(judge_stamp_of(&["a", "b", "c"], &["script"]), base);
        assert_ne!(judge_stamp_of(&keys, &["script 2"]), base);
        assert_ne!(
            orfs_key_stamped(o, "c", "s", &base),
            orfs_key_stamped(o, "c", "s", &judge_stamp_of(&["a"], &["script"]))
        );
        assert_eq!(
            orfs_key(o, "c", "s"),
            orfs_key_stamped(o, "c", "s", &judge_stamp())
        );
        // The stamp holds every key of the table.
        let all: Vec<&str> = SPECS.iter().map(|s| s.key).collect();
        assert_ne!(judge_stamp(), judge_stamp_of(&all[1..], &[]));
    }

    #[test]
    fn a_number_that_could_not_be_read_is_failed_with_the_step_and_named() {
        let row = pnr::Row::failed_for_test("droute");
        let ours = ours_from_row(&row, 1000.0);
        let c = ours.get("drt_own").unwrap();
        let Cell::Failed(w) = c else {
            panic!("{c:?}");
        };
        assert!(w.contains("the row has no `detailed.violations`"), "{w}");
        assert!(w.contains("failed step: droute"), "{w}");
        let r = record(&ours, &Facts::new());
        let t = table(&r);
        assert!(t.contains("failed:\n- ours: step droute: RTE0022"), "{t}");
        // A number nobody measured is failed, not a zero.
        let row = r.rows.iter().find(|x| x.key == "sta_wns").unwrap();
        assert_eq!(row.orfs, Cell::Failed("not measured".to_owned()));
    }

    #[test]
    fn the_table_shows_the_period_the_notes_and_both_costs() {
        let ours = Facts::from([("synth_cells".to_owned(), Cell::Value(12345.0))]);
        let t = table(&record(&ours, &Facts::new()));
        assert!(t.contains("clock period 8000 ps (v0: test;"), "{t}");
        let line = t.lines().find(|l| l.contains("cells")).unwrap();
        assert!(line.contains("12345"), "{line}");
        assert!(line.contains("[1]"), "{line}");
        assert!(t.contains(&format!("[1] {N_SYNTH}")), "{t}");
        let synth = t.lines().rfind(|l| l.starts_with("synth  ")).unwrap();
        assert!(
            synth.contains("1 2 3") && synth.contains("4 5 6"),
            "{synth}"
        );
    }

    #[test]
    fn every_step_of_our_flow_belongs_to_a_stage_of_the_comparison() {
        for macros in [pnr::MacroFlow::Mixed, pnr::MacroFlow::Manual] {
            for step in pnr::steps_with(true, true, macros, true) {
                assert!(our_stage(step).is_some(), "{step}");
            }
        }
        assert_eq!(our_stage("droute"), Some("droute"));
        assert_eq!(our_stage("timing_route"), Some("droute"));
        assert_eq!(our_stage("place_check"), Some("checks"));
        assert_eq!(our_stage("no_such_step"), None);
        assert_eq!(orfs_stage("1_synth"), "synth");
        assert_eq!(orfs_stage("2_4_floorplan_pdn"), "floorplan");
        assert_eq!(orfs_stage("3_5_place_dp"), "place");
        assert_eq!(orfs_stage("4_1_cts"), "cts");
        assert_eq!(orfs_stage("5_1_grt"), "groute");
        assert_eq!(orfs_stage("5_2_route"), "droute");
        assert_eq!(orfs_stage("5_3_fillcell"), "finish");
        assert_eq!(orfs_stage("6_finish"), "finish");
    }

    #[test]
    fn the_cost_of_a_stage_sums_time_and_takes_the_largest_peak_and_the_first_load() {
        let mut c = Vec::new();
        add_cost(&mut c, "place", 1.0, 2.0, 100, "first");
        add_cost(&mut c, "place", 3.0, 4.0, 50, "second");
        add_cost(&mut c, "cts", 5.0, 6.0, 7, "third");
        assert_eq!(c.len(), 2);
        assert_eq!(
            c[0].1,
            Cost {
                wall_s: 4.0,
                cpu_s: 6.0,
                max_rss_mib: 100,
                load: "first".to_owned()
            }
        );
    }

    #[test]
    fn the_period_comes_from_the_constraint_text_in_the_units_of_the_kit() {
        let ns = "set clk_period 8\ncreate_clock -name c -period $clk_period [get_ports clk]\n";
        assert!((period_ps(ns, Kit::Sky130).unwrap() - 8000.0).abs() < 1e-9);
        let ps = "create_clock -name c -period 1000 [get_ports clk]\n";
        assert!((period_ps(ps, Kit::Asap7).unwrap() - 1000.0).abs() < 1e-9);
        let e = period_ps("set_load 1 [all_outputs]\n", Kit::Sky130).unwrap_err();
        assert!(e.to_string().contains("no clock period"), "{e}");
        let two = "create_clock -name a -period 1 [get_ports a]\ncreate_clock -name b -period 2 [get_ports b]\n";
        let e = period_ps(two, Kit::Sky130).unwrap_err();
        assert!(e.to_string().contains("several clock periods"), "{e}");
    }

    #[test]
    fn the_key_changes_with_the_constraints_and_the_tools_not_with_the_run_folder() {
        let c =
            "export OPENROAD_EXE = /nix/a\nexport WORK_HOME = /o/1\nexport SDC_FILE = /o/1/f.sdc\n";
        let o = Path::new("/nix/orfs-1");
        let base = orfs_key(o, c, "period 1");
        let moved = c.replace("/o/1", "/o/2");
        assert_eq!(orfs_key(o, &moved, "period 1"), base);
        assert_ne!(orfs_key(o, c, "period 2"), base);
        assert_ne!(
            orfs_key(o, &c.replace("/nix/a", "/nix/b"), "period 1"),
            base
        );
        assert_ne!(orfs_key(Path::new("/nix/orfs-2"), c, "period 1"), base);
    }

    #[test]
    fn the_log_readers_take_the_lines_of_the_tools() {
        assert_eq!(
            def_units("VERSION 5.8 ;\nUNITS DISTANCE MICRONS 2000 ;\n").unwrap(),
            2000.0
        );
        assert!(def_units("DIEAREA ( 0 0 ) ;\n").is_err());
        let drt = "[INFO DRT-0199]   Number of violations = 120.\nx\n[INFO DRT-0199]   Number of violations = 0.\nTotal number of vias = 5.\n";
        assert_eq!(first_after(drt, "Number of violations ="), Some(120.0));
        assert_eq!(last_after(drt, "Number of violations ="), Some(0.0));
        let log =
            "[INFO RSZ-0032] Inserted 5 hold buffers.\n[INFO RSZ-0032] Inserted 7 hold buffers.\n";
        assert_eq!(sum_counts(log, "Inserted", "hold buffers"), 12.0);
        assert_eq!(sum_counts(log, "Inserted", "setup buffers"), 0.0);
        let grt = "Total                 100  50  50.00%   0 /  1 /  3\nfoo\nTotal                 100  50  50.00%   1 /  2 /  9\n[INFO GRT-0018] Total wirelength: 42 um\n";
        assert_eq!(grt_overflow(grt), Some(9.0));
        assert_eq!(last_after(grt, "Total wirelength:"), Some(42.0));
        assert_eq!(grt_overflow("Total 1 2\n"), None);
    }

    #[test]
    fn the_scripts_time_both_netlists_the_same_way() {
        let v = estimate_script(
            &[PathBuf::from("t.lef")],
            &[PathBuf::from("a.lib")],
            Path::new("setRC.tcl"),
            Path::new("r.def"),
            Path::new("f.v"),
            Path::new("f.spef"),
        );
        assert!(
            v.contains("estimate_parasitics -placement -spef_file {f.spef}"),
            "{v}"
        );
        assert!(v.contains("write_verilog {f.v}"), "{v}");
        let s = sta_script(
            &[PathBuf::from("a.lib")],
            Path::new("f.v"),
            "top",
            Path::new("c.sdc"),
            Path::new("f.spef"),
        );
        assert!(s.contains("link_design top"), "{s}");
        assert!(s.contains("read_spef {f.spef}"), "{s}");
        assert!(s.contains("proc sc_io_record"), "{s}");
        assert!(s.contains("read_sdc c.sdc"), "{s}");
        assert!(s.contains("set_clock_latency"), "{s}");
        // No clock is made: the clocks, groups and uncertainty are the ones of the file.
        assert!(!s.contains("create_clock"), "{s}");
        assert!(s.contains("set_propagated_clock $clk"), "{s}");
        assert!(s.contains("SC_STA"), "{s}");
        assert_eq!(
            sta_numbers("noise\nSC_STA -1.5 -30 12 0.25 -4\n").unwrap(),
            [-1.5, -30.0, 12.0, 0.25, -4.0]
        );
        assert_eq!(
            clock_timing("x\nSC_TIMING -1.5 -30 0.25 -4\n").unwrap(),
            [-1.5, -30.0, 0.25, -4.0]
        );
        assert!(clock_timing("SC_TIMING 1 2 3\n").is_err());
        assert!(clock_timing("none\n").is_err());
        assert_eq!(io_latency("SC_IOLAT clk 2007 1.5256\n").unwrap(), 1.5256);
        assert!(io_latency("SC_IOLAT clk 0 0\n").is_err());
        assert!(io_latency("none\n").is_err());
        let e = sta_numbers("nothing\n").unwrap_err();
        assert!(e.to_string().contains("no SC_STA line"), "{e}");
        let e = sta_numbers("SC_STA 1 2\n").unwrap_err();
        assert!(e.to_string().contains("bad SC_STA line"), "{e}");
    }

    #[test]
    fn the_extracted_timing_is_read_from_the_final_report_and_marked_absent_for_ours() {
        let mut f = Facts::new();
        orfs_extracted(
            r#"{"finish__timing__setup__ws": -0.5, "finish__timing__setup__tns": -7.0, "finish__timing__hold__ws": 0.25}"#,
            1000.0,
            &mut f,
        )
        .unwrap();
        assert_eq!(f.get("rcx_wns"), Some(&Cell::Value(-500.0)));
        assert_eq!(f.get("rcx_tns"), Some(&Cell::Value(-7000.0)));
        assert_eq!(f.get("rcx_hold_wns"), Some(&Cell::Value(250.0)));
        let e = orfs_extracted("{}", 1.0, &mut f).unwrap_err();
        assert!(e.to_string().contains("finish__timing__setup__ws"), "{e}");
    }
}
