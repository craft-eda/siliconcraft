//! `cargo xtask bench synth-compare`: our synthesis against the Yosys and ABC reference script
//! (`bench/reference/synth.ys`) on the designs of issue 1205, at the same clock period.
//!
//! Ours is the corpus flow of `bench corpus synth` (full buffering, `--signoff` to keep the written
//! netlist), the reference is the script filled from `bench/reference/synth.toml` (the same
//! `read_slang` options as the package, `abc -D <period>`). Each netlist is then judged by the same
//! measures: the Liberty area of its cells (`synth_area::design_totals`, every module instance
//! counted) and, from one timer (`OpenSTA`, no wires) with one constraint text, the delay of the
//! critical setup path. The constraint text is the corpus constraint file of the variant with the
//! driving cell and the output load of the reference script (`library.sky130_hd.driving_cell` and
//! `load_ff` of `bench/reference/synth.toml`), the clock periods at `timing::CLOCK_PERIOD` and the
//! io delays 0, so the delay is the logic delay of the path (as the corpus timing columns).
//!
//! A design with memory macros keeps them as black boxes on both sides; the macros of the
//! reference netlist are renamed to the view cell that our flow instantiates, so both netlists
//! read the same Liberty file of the macro.
//!
//! The row of a design holds both sides, the ratios ours over reference, and the verdict of the
//! equivalence check of our netlist (the corpus flow `--equiv`). A side that fails is a failed
//! side with its reason, never a zero; the other side and the other designs go on. Needs
//! `nix develop .#ref`. Not part of CI; the tests are.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use crate::pulp::elaborate::{git, load_average, machine, read};
use crate::pulp::kit::Kit;
use crate::pulp::manifest::{MANIFEST, Manifest, Variant};
use crate::pulp::pnr;
use crate::pulp::results::{Machine, utc_stamp, write_new};
use crate::pulp::synth::{self, Buffering, EquivRow, Row as OursRow, STEPS};
use crate::pulp::timing::{self, PathTiming, Reference, SdcUnits};
use crate::ref_synth::{CONFIG, Config, SCRIPT};
use crate::synth_area::{self, LibCells, design_totals, liberty_files_cells};

pub(crate) mod cache;
pub(crate) mod sweep;

/// Which synthesis our flow is compared with (`--reference`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub(crate) enum RefKind {
    /// The script `bench/reference/synth.ys`: Yosys `synth`, then `abc -D <period>`.
    Yosys,
    /// The synthesis stage of the pinned OpenROAD-flow-scripts (`SC_ORFS`), run as ORFS runs it
    /// (`abc_speed.script`, the platform constraint file of ABC).
    Orfs,
    /// The Yosys steps of `bench/reference/synth.ys` up to the `abc` call, then
    /// `abc -D <period> -script <file>`, the file being `abc_speed.script` of the pinned ORFS
    /// flow scripts with `-D <period>` on `&nf`, `upsize` and `dnsize`.
    AbcSpeed,
}

impl RefKind {
    /// The differences of ours and this reference that the ratios do not show.
    fn caveats(self) -> Vec<String> {
        let c = match self {
            RefKind::Yosys => CAVEATS,
            RefKind::Orfs => ORFS_CAVEATS,
            RefKind::AbcSpeed => ABC_SPEED_CAVEATS,
        };
        c.iter().map(|s| (*s).to_owned()).collect()
    }

    /// The label of the reference in a row and in the table; `orfs` is the pinned flow scripts
    /// (the resolved `SC_ORFS`), which the label of the ORFS reference names.
    pub(crate) fn label(self, orfs: Option<&str>) -> String {
        match (self, orfs) {
            (RefKind::Yosys, _) => "Yosys+ABC (bench/reference/synth.ys, abc -D period)".to_owned(),
            (RefKind::Orfs, Some(pin)) => {
                format!("ORFS synthesis (stage 1_synth, abc_speed.script) of {pin}")
            }
            (RefKind::Orfs, None) => "ORFS synthesis (stage 1_synth, abc_speed.script)".to_owned(),
            (RefKind::AbcSpeed, Some(pin)) => format!("{ABC_SPEED_LABEL} of {pin}"),
            (RefKind::AbcSpeed, None) => ABC_SPEED_LABEL.to_owned(),
        }
    }
}

/// The version of the record layout.
pub(crate) const SCHEMA_VERSION: u32 = 1;
/// The suite folder of the records under `bench/results/`.
pub(crate) const SUITE: &str = "synth-compare";
/// The target of the records (and the folder of the kit under the suite).
pub(crate) const TARGET: &str = "synth-compare-sky130";
const SCRATCH_DIR: &str = "target/bench/synth-compare";
const RESULTS_DIR: &str = "bench/results/synth-compare";
/// The corpus variants of issue 1205.
pub(crate) const DESIGNS: [&str; 5] = [
    "ibex.minimal",
    "cv32e40p.default",
    "cvfpu.full",
    "ibex.full",
    "snitch_cluster.minimal",
];
/// The output pin of the driving cell of the reference script (`buf_2`), for `set_driving_cell`.
const DRIVING_PIN: &str = "X";

/// What the delay of the critical path includes.
const CONSTRAINTS: &str = "the corpus constraint file of the variant, clock periods 10 us, io delays 0, \
set_driving_cell and set_load as in the constraint file of abc in the reference script \
(library.sky130_hd.driving_cell and load_ff of bench/reference/synth.toml), no wires, \
OpenSTA on both netlists; the critical path is the longest setup path by delay (launch edge to \
endpoint) over the 20000 least-slack paths of each path group, so a half-cycle path of a clock \
gate latch does not stand for the design";

/// The label of the ABC speed reference. It is not the ORFS flow: only the ABC script is from it.
const ABC_SPEED_LABEL: &str = "ABC speed script with the target period (bench/reference/synth.ys, abc -D period -script abc_speed.script with -D)";

/// The differences of ours and the ABC speed reference that the ratios do not show.
const ABC_SPEED_CAVEATS: &[&str] = &[
    "The reference runs the Yosys steps of bench/reference/synth.ys unchanged, then `abc -D \
     <period> -constr <file> -liberty <lib> -script <file>`. The script file is \
     flow/scripts/abc_speed.script of the pinned OpenROAD-flow-scripts (SC_ORFS), with `-D \
     <period>` (picoseconds, the target of the point) added to every `&nf`, `upsize` and `dnsize` \
     command (`&nf -h`, `upsize -h` and `dnsize -h` of the pinned yosys-abc give the flag); the \
     other lines are as in the source. Yosys fills {D} only in its own default scripts, so the \
     number is written into the file for each run. It is not the ORFS synthesis stage: the \
     Yosys steps, the constraint file of ABC and the flow around it are those of the Yosys \
     reference.",
    "In the pinned ABC `&nf -D` does not change the mapping (the same gates at every target, \
     the same cell count at 8.45 and 13 ns on ibex.minimal); only `upsize` and `dnsize` use the \
     target. The `-D` on `&nf` is kept and has no effect there, so the mapping of this reference \
     is the same at every period and the period reaches only the sizing. The Yosys reference \
     has the same property: its cell count is constant over the sweep of ibex.minimal.",
    "Ours synthesises under the corpus constraint copy (reference inverter as driving cell, \
     fanout-of-4 load) and the reference script under its own constraint file (driving cell and \
     load of the library entry); both netlists are timed under the second, with io delays 0.",
    "abc_speed.script ends in `buffer -c; topo; stime -c; upsize -D <p> -c; dnsize -D <p> -c` \
     (`<p>` the target period), so ABC buffers and sizes the \
     reference netlist; ours has the buffer trees of opt.buffer and the copies of modules. The \
     area of both counts every module instance. The reference has no mapped netlist before \
     buffering (`map_netlist` is absent): that run cuts the default ABC script, not this one.",
    "Wall time: ours is the sum of the synthesis steps at the thread count of the run (the \
     equivalence check and the timing steps are not in it); the reference is the wall time of one \
     Yosys process (single threaded apart from ABC).",
];

/// The differences of ours and the ORFS synthesis that the ratios do not show.
const ORFS_CAVEATS: &[&str] = &[
    "Ours synthesises under the corpus constraint copy (reference inverter as driving cell, \
     fanout-of-4 load). The ORFS synthesis runs ABC under the platform constraint file \
     (abc.constr: ABC_DRIVER_CELL sky130_fd_sc_hd__buf_1, ABC_LOAD_IN_FF 5 of the platform \
     config.mk) and reads the corpus constraint text of the variant (the same copy as ours). Both \
     netlists are timed under the evaluation constraint (driving cell and load of the Yosys \
     reference script, io delays 0).",
    "abc_speed.script ends in `buffer -c; upsize -c; dnsize -c`, so ABC buffers and sizes the ORFS \
     netlist; ours has the buffer trees of opt.buffer and the copies of modules. The area of both \
     counts every module instance.",
    "abc_speed.script has no {D} term: ABC gets no clock period, so the ORFS netlist does not \
     depend on the period; the period reaches the ORFS flow through its constraint file only.",
    "Wall time: ours is the sum of the synthesis steps at the thread count of the run (the \
     equivalence check and the timing steps are not in it); the ORFS side is the whole stage \
     1_synth (canonicalize, the Yosys synthesis, the synth_odb step and the metrics), which \
     includes the writing of its database.",
];

/// The differences of the two flows that the ratios do not show.
const CAVEATS: &[&str] = &[
    "Ours synthesises under the corpus constraint copy (reference inverter as driving cell, \
     fanout-of-4 load) and the reference script under its own constraint file (driving cell and \
     load of the library entry); both netlists are timed under the second, with io delays 0.",
    "Ours includes the buffer trees of opt.buffer and the copies of modules; the reference \
     has no buffering. The area of both counts every module instance.",
    "Wall time: ours is the sum of the synthesis steps at the thread count of the run (the \
     equivalence check and the timing steps are not in it); the reference is the wall time of one \
     Yosys process (single threaded apart from ABC).",
];

/// The figures of a mapped netlist before buffering and sizing, named as the `map.netlist.*`
/// metrics of the corpus (`area_um2`, `cells`, `flops`). The signal pin count is not here: the
/// reference netlist is judged by the text reader of `synth_area`, not read through our netlist
/// reader, which the pin count of the corpus (`map.netlist.instance_pins`) needs.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct MapNetlist {
    /// Liberty area, um^2, every module instance counted.
    pub area_um2: f64,
    pub cells: u64,
    pub flops: u64,
}

/// One side of a design.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Side {
    /// Liberty area of the written netlist, um^2 (every module instance counted).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub area_um2: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cells: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub flops: Option<u64>,
    /// Count and Liberty area per class of cell (G5), by the Liberty function of the cell:
    /// `flop`, `latch`, `clock gate`, the combinational classes of `cell_class`, and
    /// `unclassified` for cells the kit library does not describe (a macro view).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub classes: BTreeMap<String, ClassArea>,
    /// The mapped netlist before buffering and sizing: the same script with its `abc` call cut
    /// after the mapping (reference side only; ours is `area_um2`, `cells` and `flops` of the
    /// `map` step in the corpus record). Absent when it was not measured.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub map_netlist: Option<MapNetlist>,
    /// The delay (ns) of the longest setup path, from the launch edge, `OpenSTA`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub critical_path_ns: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub startpoint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub endpoint: Option<String>,
    /// Wall time of the synthesis, seconds (see the caveats).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wall_s: Option<f64>,
    /// The wall time (and the netlist, area and timing) are from the cache of the reference side,
    /// not from this run.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub wall_cached: bool,
    /// The warnings `OpenSTA` printed on the netlist.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub opensta_warnings: Vec<String>,
    /// Remarks on a number that is there (for example a report cut at its path limit).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
    /// Why a number is missing: one entry per failed step.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub failed: Vec<String>,
}

/// The cells of one class and their Liberty area.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ClassArea {
    pub cells: u64,
    pub area_um2: f64,
}

/// Puts the class areas of the netlist file into `side`. Done after the cache of the reference
/// side, which stores no classes, so a cached entry gets them from its netlist.
fn add_classes(judge: &Judge, side: &mut Side, netlist: &Path) {
    match read(netlist).and_then(|t| design_totals(&t, &judge.areas)) {
        Ok(t) => side.classes = class_areas(&t),
        Err(e) => side.notes.push(format!("class areas: {e:#}")),
    }
}

/// The classes of a netlist from its totals; the area the classes do not cover is
/// `unclassified`.
fn class_areas(t: &synth_area::Totals) -> BTreeMap<String, ClassArea> {
    let mut out: BTreeMap<String, ClassArea> = t
        .classes
        .iter()
        .map(|(k, (c, a))| {
            (
                (*k).to_owned(),
                ClassArea {
                    cells: *c,
                    area_um2: *a,
                },
            )
        })
        .collect();
    let (cells, area) = out
        .values()
        .fold((0, 0.0), |(c, a), x| (c + x.cells, a + x.area_um2));
    if t.cells > cells {
        out.insert(
            "unclassified".to_owned(),
            ClassArea {
                cells: t.cells - cells,
                area_um2: (t.area - area).max(0.0),
            },
        );
    }
    out
}

/// Ours over the reference; absent when either number is.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Ratios {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub area: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub critical_path: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cells: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wall: Option<f64>,
}

/// One design.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Row {
    /// `pulp/<variant>`.
    pub design_id: String,
    pub top: String,
    /// The clock period both flows target, ps, and where it comes from.
    pub period_ps: u64,
    pub period_source: String,
    pub ours: Side,
    pub reference: Side,
    /// What `reference` is (`RefKind::label`); absent in a record of before `--reference`, which
    /// is the Yosys and ABC script.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reference_label: Option<String>,
    pub ratios: Ratios,
    /// The status of our corpus flow (`ok`, or the status of its first failed step) and that step.
    pub ours_status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ours_failed_step: Option<String>,
    /// The verdict of the equivalence check of our netlist; absent when it was not run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub equiv: Option<EquivRow>,
    /// The period sweep (`--sweep`): both flows at several target periods of this design, the
    /// curves and the two bar figures. `ours` and `reference` above are the run at the design
    /// period (factor 1).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sweep: Option<sweep::Sweep>,
    pub loadavg_start: String,
    pub loadavg_end: String,
}

/// One run of the command.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Record {
    pub schema_version: u32,
    #[serde(rename = "sweep_id")]
    pub id: String,
    pub target_id: String,
    pub kit: String,
    /// The timer of the critical path, and what its constraints are.
    pub timer: String,
    pub constraints: String,
    /// `run.threads` of our flow.
    pub threads: u32,
    pub siliconcraft_commit: String,
    pub siliconcraft_dirty: bool,
    pub flake_lock_sha256: String,
    pub yosys: String,
    pub opensta: String,
    /// The pinned OpenROAD-flow-scripts of an ORFS reference (`--reference orfs`); absent for the
    /// Yosys script.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub orfs: Option<String>,
    pub machine: Machine,
    pub loadavg_start: String,
    pub loadavg_end: String,
    pub caveats: Vec<String>,
    pub rows: Vec<Row>,
}

/// Reads and checks the text of a record file (`cargo xtask docs` reads every file of
/// `bench/results/`). `rel` is its path under `bench/results/synth-compare/`.
///
/// # Errors
/// A file that is not a record, has another schema version, or is not named
/// `<target>/<stamp>-<target>.json`.
pub(crate) fn validate(rel: &Path, text: &str) -> Result<Record> {
    let r: Record = serde_json::from_str(text).context("not a synth-compare record")?;
    if r.schema_version != SCHEMA_VERSION {
        bail!(
            "schema version {} is not {SCHEMA_VERSION}",
            r.schema_version
        );
    }
    let name = format!("{}/{}.json", r.target_id, r.id);
    if rel.to_str() != Some(name.as_str()) {
        bail!("the file is {}, its content names {name}", rel.display());
    }
    if !r.id.ends_with(&format!("-{}", r.target_id)) {
        bail!("the sweep id `{}` does not end in -{}", r.id, r.target_id);
    }
    Ok(r)
}

/// Ours over the reference. `None` when the reference is not above 0 (no ratio of a zero).
pub(crate) fn ratio(ours: Option<f64>, reference: Option<f64>) -> Option<f64> {
    match (ours, reference) {
        (Some(o), Some(r)) if r > 0.0 => Some(o / r),
        _ => None,
    }
}

fn ratios(ours: &Side, reference: &Side) -> Ratios {
    #[allow(clippy::cast_precision_loss, reason = "cell counts are far below 2^52")]
    let cells = |s: &Side| s.cells.map(|c| c as f64);
    Ratios {
        area: ratio(ours.area_um2, reference.area_um2),
        critical_path: ratio(ours.critical_path_ns, reference.critical_path_ns),
        cells: ratio(cells(ours), cells(reference)),
        wall: ratio(ours.wall_s, reference.wall_s),
    }
}

/// The wall time of the synthesis steps of a row of the corpus flow: the sum over the steps of
/// the flow, without the equivalence check and the timing steps.
pub(crate) fn synthesis_wall_s(row: &OursRow) -> f64 {
    row.steps
        .iter()
        .filter(|s| STEPS.contains(&s.step.as_str()))
        .map(|s| s.wall_s)
        .sum()
}

/// The options of the corpus flow for our side of design `id`.
fn ours_options(
    o: &Options,
    id: &str,
    period_ps: Option<u64>,
    equiv: Option<synth::EquivRun>,
) -> Result<synth::Options> {
    Ok(synth::Options {
        corpus: crate::pulp::set::Corpus::Pulp,
        variants: vec![id.to_owned()],
        max_cells: crate::pulp::manifest::parse_cells("5M")?,
        max_size: "5M".to_owned(),
        cpu_limit_s: Some(o.cpu_limit_s),
        mem_cap_mib: None,
        jobs: 1,
        dry: true,
        record: false,
        summary: None,
        to: None,
        profile: None,
        equiv,
        kit: Kit::Sky130,
        buffering: o.buffering,
        threads: o.threads,
        extra_sets: o.sets.clone(),
        period_ps,
        signoff: o.buffering == Buffering::Full,
        keep_netlist: o.buffering != Buffering::Full,
        windows: None,
        abc_scripts: false,
        best: false,
    })
}

/// The constraint text both timers read: the corpus constraint file of the variant with the
/// driving cell and the load of the reference script.
///
/// `load_ff` is in fF, the load of `abc -constr`; the unit of the library is pF.
///
/// # Errors
/// The errors of [`timing::timed_text`].
pub(crate) fn eval_sdc(sdc: &str, driving_cell: &str, load_ff: f64, kit: Kit) -> Result<String> {
    // The output pin is that of the plain buffers of the library.
    if !driving_cell.contains("__buf_") {
        bail!(
            "the driving cell {driving_cell} is not a plain buffer; its output pin is not `{DRIVING_PIN}`"
        );
    }
    for c in ["set_driving_cell", "set_load"] {
        if !sdc.contains(c) {
            bail!(
                "the constraint file has no {c}: the driver and load of the reference script would not be applied"
            );
        }
    }
    let reference = Reference {
        driving_cell: driving_cell.to_owned(),
        driving_pin: DRIVING_PIN.to_owned(),
        input_pin: String::new(),
        fanout: 0,
        load: load_ff * 0.001 / kit.cap_unit_pf(),
    };
    let units = SdcUnits {
        time_ns: kit.time_unit_ns(),
        cap_pf: kit.cap_unit_pf(),
        reference: Some(&reference),
    };
    timing::timed_text(sdc, timing::CLOCK_PERIOD, &units)
}

/// The netlist with every module type that starts like a black box pattern (`name$*`, a Yosys
/// selection of the design entry) renamed to `view`. The type is written escaped by Yosys
/// (`\name$...`).
///
/// # Errors
/// A pattern that does not end in `*` or has another `*`, or a netlist with no such instance.
pub(crate) fn rename_blackboxes(netlist: &str, patterns: &[String], view: &str) -> Result<String> {
    let mut text = netlist.to_owned();
    for p in patterns {
        let prefix = match p.strip_suffix('*') {
            Some(x) if !x.contains('*') => format!("\\{x}"),
            _ => bail!("the black box pattern `{p}` is not `<name>*`"),
        };
        let mut out = String::with_capacity(text.len());
        let mut rest = text.as_str();
        let mut n = 0;
        while let Some(i) = rest.find(&prefix) {
            out.push_str(&rest[..i]);
            let tail = &rest[i..];
            let end = tail.find(char::is_whitespace).unwrap_or(tail.len());
            out.push_str(view);
            rest = &tail[end..];
            n += 1;
        }
        out.push_str(rest);
        if n == 0 {
            bail!("the netlist has no instance of the black box `{p}`");
        }
        text = out;
    }
    Ok(text)
}

/// The paths per path group that [`delay_script`] asks `OpenSTA` for. The order is by slack, so a
/// half-cycle path (a clock gate latch) comes before the full-cycle paths that are longer in
/// delay; the longest path is then taken over these paths, not as the one of least slack.
const PATHS_PER_GROUP: u32 = 20_000;

/// The script of `OpenSTA` for the longest setup path: the libraries, the netlist, the
/// constraints and the setup paths of every group, one per endpoint, in the full format.
pub(crate) fn delay_script(libs: &[PathBuf], netlist: &Path, top: &str, sdc: &Path) -> String {
    use std::fmt::Write as _;
    let mut s = String::new();
    for l in libs {
        let _ = writeln!(s, "read_liberty {}", l.display());
    }
    let _ = write!(
        s,
        "read_verilog {}\nlink_design {top}\nread_sdc {}\n\
         puts \"SC_PATHS_BEGIN\"\n\
         report_checks -path_delay max -group_path_count {PATHS_PER_GROUP} \
         -unique_paths_to_endpoint -digits 6 -format full\n\
         puts \"SC_PATHS_END\"\n",
        netlist.display(),
        sdc.display()
    );
    s
}

/// The longest setup path of the output of [`delay_script`], in ns (`unit_ns` is the time unit of
/// the Liberty files): the delay from the launch edge to the endpoint, the most over the paths of
/// the report, recovery and removal checks left out. The path is returned with whether the
/// report was full (as many paths as asked in a group may mean more exist).
///
/// # Errors
/// No path block, or no setup path in it.
pub(crate) fn longest_setup_path(text: &str, unit_ns: f64) -> Result<(PathTiming, bool)> {
    let block = text
        .split("SC_PATHS_BEGIN")
        .nth(1)
        .and_then(|t| t.split("SC_PATHS_END").next())
        .context("no path block in the OpenSTA output")?;
    let paths = crate::pulp::timing::sta_paths(block);
    let best = paths
        .iter()
        .filter(|p| !p.asynchronous)
        .max_by(|a, b| a.delay.total_cmp(&b.delay))
        .context("no setup path in the OpenSTA output")?;
    // A group is cut when it holds as many paths as were asked for.
    let mut per_group = std::collections::BTreeMap::<&str, usize>::new();
    let mut group = "";
    for l in block.lines() {
        if let Some(g) = l.trim().strip_prefix("Path Group:") {
            group = g.trim();
        } else if l.trim().ends_with("slack (MET)") || l.trim().ends_with("slack (VIOLATED)") {
            *per_group.entry(group).or_default() += 1;
        }
    }
    let full = per_group.values().any(|n| *n >= PATHS_PER_GROUP as usize);
    Ok((
        PathTiming {
            path_delay_ns: best.delay * unit_ns,
            slack_ns: Some(best.slack * unit_ns),
            startpoint: best.start.clone(),
            endpoint: best.end.clone(),
        },
        full,
    ))
}

/// The command line options.
#[allow(
    clippy::struct_excessive_bools,
    reason = "the switches of one command line"
)]
pub(crate) struct Options {
    pub designs: Vec<String>,
    pub threads: u32,
    pub equiv: bool,
    pub equiv_time: Option<u64>,
    pub cpu_limit_s: u64,
    pub record: bool,
    /// The factors of the design period to sweep (`--sweep`), one of them 1; none for the plain
    /// comparison at the design period.
    pub sweep: Option<Vec<f64>>,
    /// `--set NAME=VALUE` of our corpus flow, as of `bench corpus synth`. A run with any is not
    /// recorded.
    pub sets: Vec<String>,
    /// `--fresh`: run the reference again and rewrite its cache entry.
    pub fresh: bool,
    /// `--reference`: the synthesis that ours is compared with.
    pub reference: RefKind,
    /// `--orfs-timeout`: the wall time limit of the ORFS synthesis stage, seconds.
    pub orfs_timeout_s: u64,
    /// `--buffering`: the buffering mode of our flow, `full` or `logical` (the corpus default
    /// is `synth::DEFAULT_BUFFERING`).
    pub buffering: Buffering,
}

/// The tools and data every design shares.
struct Env<'a> {
    root: &'a Path,
    o: &'a Options,
    cfg: Config,
    manifest: Manifest,
    sc: PathBuf,
    yosys: PathBuf,
    opensta: PathBuf,
    hd: PathBuf,
    kit_libertys: Vec<PathBuf>,
    /// The compiled library of the kit, which gives the class of each cell.
    kit_sclibs: Vec<PathBuf>,
    buffering: crate::pulp::kit::BufferingKit,
    /// The resolved pinned flow scripts of `--reference orfs`.
    orfs: Option<String>,
    pkg: PathBuf,
}

impl Env<'_> {
    /// The label of the reference of this run.
    fn reference_label(&self) -> String {
        self.o.reference.label(self.orfs.as_deref())
    }
}

/// A period in ps as ns.
#[allow(
    clippy::cast_precision_loss,
    reason = "a period in ps is far below 2^52"
)]
fn period_ns(ps: u64) -> f64 {
    ps as f64 / 1000.0
}

/// Ratios of a design in one line.
fn fmt_ratio(r: Option<f64>) -> String {
    r.map_or("-".to_owned(), |x| format!("{x:.3}"))
}

/// The table printed after the run, and the lines of the failures.
pub(crate) fn table(rows: &[Row]) -> String {
    use std::fmt::Write as _;
    let mut s = String::new();
    let _ = writeln!(
        s,
        "design                  period  area ours   area ref   ratio | path ours  path ref   ratio | \
         cells ours  cells ref   ratio | wall ours  wall ref   ratio | ref area before buffering  ref cells before buffering | equiv"
    );
    let num = |x: Option<f64>, w: usize, d: usize| {
        x.map_or_else(|| format!("{:>w$}", "-"), |v| format!("{v:>w$.d$}"))
    };
    #[allow(clippy::cast_precision_loss, reason = "cell counts are far below 2^52")]
    let cnt = |c: Option<u64>| c.map(|c| c as f64);
    for r in rows {
        let equiv = match &r.equiv {
            Some(e) => e.status.clone(),
            None => "not checked".to_owned(),
        };
        let _ = writeln!(
            s,
            "{:<22} {:>6.1}  {} {} {:>7} | {} {} {:>7} | {} {} {:>7} | {} {} {:>7} | {:>26} {:>27} | {}",
            r.design_id.trim_start_matches("pulp/"),
            period_ns(r.period_ps),
            num(r.ours.area_um2, 10, 0),
            num(r.reference.area_um2, 10, 0),
            fmt_ratio(r.ratios.area),
            num(r.ours.critical_path_ns, 9, 3),
            num(r.reference.critical_path_ns, 9, 3),
            fmt_ratio(r.ratios.critical_path),
            num(cnt(r.ours.cells), 11, 0),
            num(cnt(r.reference.cells), 10, 0),
            fmt_ratio(r.ratios.cells),
            num(r.ours.wall_s, 9, 1),
            num(r.reference.wall_s, 9, 1),
            fmt_ratio(r.ratios.wall),
            num(r.reference.map_netlist.as_ref().map(|m| m.area_um2), 26, 0),
            num(
                cnt(r.reference.map_netlist.as_ref().map(|m| m.cells)),
                27,
                0
            ),
            equiv,
        );
    }
    for r in rows {
        if let Some(sw) = &r.sweep {
            s.push('\n');
            s.push_str(&sweep::table(r.design_id.trim_start_matches("pulp/"), sw));
        }
    }
    for r in rows {
        if let Some(l) = &r.reference_label {
            let _ = writeln!(
                s,
                "reference of {}: {l}",
                r.design_id.trim_start_matches("pulp/")
            );
        }
    }
    for r in rows {
        if r.reference.wall_cached {
            let _ = writeln!(
                s,
                "NOTE {}: the reference wall time (and netlist, area and timing) are cached from an earlier run",
                r.design_id.trim_start_matches("pulp/")
            );
        }
    }
    for f in side_failures(rows) {
        let _ = writeln!(s, "FAILED {f}");
    }
    s
}

/// The failed steps of every side of every run, `<design> <side>: <reason>`; the runs of a sweep
/// other than the design period say their target.
fn side_failures(rows: &[Row]) -> Vec<String> {
    let mut out = Vec::new();
    for r in rows {
        let mut push = |tag: &str, o: &Side, rf: &Side| {
            for (who, side) in [("ours", o), ("reference", rf)] {
                for f in &side.failed {
                    out.push(format!("{}{tag} {who}: {f}", r.design_id));
                }
            }
        };
        push("", &r.ours, &r.reference);
        if let Some(sw) = &r.sweep {
            for p in sw.points.iter().filter(|p| p.period_ps != r.period_ps) {
                push(
                    &format!(" (target {} ps)", p.period_ps),
                    &p.ours,
                    &p.reference,
                );
            }
        }
    }
    out
}

/// `OpenSTA` on `script`: the text of both streams, kept in `log`. A failed run is an error; the
/// warnings are returned, not refused.
fn run_sta(bin: &Path, script: &Path, log: &Path) -> Result<(String, Vec<String>)> {
    let out = std::process::Command::new(bin)
        .args(["-no_init", "-no_splash", "-exit"])
        .arg(script)
        .output()
        .with_context(|| format!("cannot run {}", bin.display()))?;
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    std::fs::write(log, &text)?;
    if !out.status.success() {
        bail!("OpenSTA exited with {}: see {}", out.status, log.display());
    }
    let warnings = crate::pulp::timing::sta_warnings(&text);
    Ok((text, warnings))
}

/// The area, the cell counts and the critical path of `netlist` into `side`, each step recorded
/// as failed with its reason when it does not work.
/// What both netlists of a design are judged by: the libraries (the kit and the views of the
/// memory macros), their cells and the constraint file.
struct Judge<'a> {
    env: &'a Env<'a>,
    top: &'a str,
    libertys: Vec<PathBuf>,
    areas: LibCells,
    sdc: PathBuf,
}

impl Judge<'_> {
    fn measure(&self, side: &mut Side, netlist: &Path, dir: &Path) {
        measure_netlist(self, side, netlist, dir);
    }
}

/// The figures of the netlist text, by the reader and library cells that judge the final one.
fn map_netlist_of(netlist: &str, areas: &LibCells) -> Result<MapNetlist> {
    let t = design_totals(netlist, areas)?;
    Ok(MapNetlist {
        area_um2: t.area,
        cells: t.cells,
        flops: t.flops,
    })
}

/// Puts the figures of the netlist file `pre` (the mapped netlist before buffering and sizing)
/// into `side.map_netlist`, leaving the figures of the final netlist alone.
fn record_map_netlist(side: &mut Side, pre: &Path, areas: &LibCells) {
    match read(pre).and_then(|t| map_netlist_of(&t, areas)) {
        Ok(m) => side.map_netlist = Some(m),
        Err(e) => side.failed.push(format!("area before buffering: {e:#}")),
    }
}

fn measure_netlist(j: &Judge, side: &mut Side, netlist: &Path, dir: &Path) {
    let (env, top, libertys, areas, sdc) = (j.env, j.top, &j.libertys, &j.areas, &j.sdc);
    let totals = read(netlist).and_then(|t| design_totals(&t, areas));
    match totals {
        Ok(t) => {
            side.area_um2 = Some(t.area);
            side.cells = Some(t.cells);
            side.flops = Some(t.flops);
        }
        Err(e) => side.failed.push(format!("area: {e:#}")),
    }
    let script = dir.join("sta.tcl");
    let timed = (|| -> Result<(PathTiming, Vec<String>, bool)> {
        std::fs::write(&script, delay_script(libertys, netlist, top, sdc))?;
        let (text, warnings) = run_sta(&env.opensta, &script, &dir.join("sta.log"))?;
        let (p, full) = longest_setup_path(&text, 1.0)?;
        Ok((p, warnings, full))
    })();
    match timed {
        // A warning is a pin or port that the timer could not connect: the paths through it are
        // missing, so the delay is not a number of this netlist.
        Ok((_, warnings, _)) if !warnings.is_empty() => {
            side.failed.push(format!(
                "timing: {} OpenSTA warnings, the paths through the unconnected pins are not timed; first: {}",
                warnings.len(),
                warnings[0]
            ));
            side.opensta_warnings = warnings;
        }
        Ok((p, _, full)) => {
            side.critical_path_ns = Some(p.path_delay_ns);
            side.startpoint = p.startpoint;
            side.endpoint = p.endpoint;
            if full {
                side.notes.push(format!(
                    "the longest path is of the {PATHS_PER_GROUP} least-slack paths of a group that the report cut"
                ));
            }
        }
        Err(e) => side.failed.push(format!("timing: {e:#}")),
    }
}

/// Our side: the corpus flow, then the area and the timing of the netlist it kept.
fn ours_side(env: &Env, v: &Variant, period_ps: Option<u64>) -> Result<(Side, OursRow, PathBuf)> {
    let equiv = if env.o.equiv {
        Some(synth::EquivRun {
            time_s: env.o.equiv_time,
            engine: "induct".to_owned(),
            table: synth::equiv_table(&read(&env.root.join(synth::EQUIV_TABLE))?)?,
        })
    } else {
        None
    };
    let o = &ours_options(env.o, &v.id, period_ps, equiv)?;
    let logs = synth::run(env.root, o)?;
    let rows = read(&logs.join("rows.jsonl"))?;
    let line = rows
        .lines()
        .next()
        .context("the corpus flow wrote no row")?;
    let row: OursRow = serde_json::from_str(line).context("the row of the corpus flow")?;
    let netlist = logs.join(&v.id).join(synth::SIGNOFF_DIR).join("netlist.v");
    let mut side = Side {
        wall_s: Some(synthesis_wall_s(&row)),
        ..Side::default()
    };
    if !netlist.is_file() {
        side.failed.push(format!(
            "our flow kept no netlist: status {}, step {:?}, {}",
            row.status.as_str(),
            row.failed_step,
            row.first_error.as_deref().unwrap_or("")
        ));
    }
    Ok((side, row, netlist))
}

/// The configuration with the target of the script set to the period of the run, not the one of
/// the file.
fn cfg_at(env: &Env, id: &str, target_ps: u64) -> Result<Config> {
    let mut cfg = env.cfg.clone();
    cfg.design
        .get_mut(id)
        .with_context(|| format!("{CONFIG}: no design `{id}`"))?
        .target_ps = target_ps;
    Ok(cfg)
}

/// The reference side, measured: from the cache when its key is unchanged (and not `--fresh`),
/// else the script of Yosys run and its netlist judged, and stored.
fn cached_reference(
    env: &Env,
    v: &Variant,
    judge: &Judge,
    dir: &Path,
    view: Option<&str>,
    target_ps: u64,
) -> Result<Side> {
    std::fs::create_dir_all(dir)?;
    let run = || -> Result<(Side, String)> {
        let (mut side, netlist, pre) = reference_side(env, v, dir, view, target_ps)?;
        judge.measure(&mut side, &netlist, dir);
        match pre {
            Some(Ok(pre)) => record_map_netlist(&mut side, &pre, &judge.areas),
            Some(Err(e)) => side
                .failed
                .push(format!("mapped netlist before buffering: {e:#}")),
            None => {}
        }
        Ok((side, read(&netlist)?))
    };
    let cache_dir = env.root.join(cache::DIR);
    let key = reference_key(env, v, judge, dir, view, target_ps);
    let key = match key {
        Ok(k) => k,
        Err(e) => {
            println!("note: reference cache not used: {e:#}");
            return run().map(|(s, _)| s);
        }
    };
    let (side, netlist, outcome) = cache::get_or_run(&cache_dir, &key, env.o.fresh, run)?;
    if outcome == cache::Outcome::Hit {
        println!("{}: reference reused from the cache", v.id);
        // The file is for a reader of the run folder; the side does not need it.
        if let Err(e) = std::fs::write(dir.join("netlist.v"), netlist) {
            println!(
                "note: {}: netlist.v of the cached reference not written: {e}",
                v.id
            );
        }
    }
    Ok(side)
}

/// The files the filled script reads: sources, headers and the golden map.
fn read_files(p: &crate::ref_synth::Prepared) -> Vec<PathBuf> {
    let mut files = p.sources.clone();
    files.extend(p.headers.iter().cloned());
    files.push(p.golden_map.clone());
    files
}

/// What judges a reference netlist, as text for the key: the constraint text, the text of the
/// timer script (with placeholder paths; it holds the report path limit), the timer pin and the
/// macro view name.
fn judge_text(sdc: &str, top: &str, sta_pin: &str, view: Option<&str>) -> String {
    let script = delay_script(&[], Path::new("<netlist>"), top, Path::new("<sdc>"));
    format!("{sdc}\n{script}\nsta={sta_pin}\npaths={PATHS_PER_GROUP}\nview={view:?}\n")
}

/// The key of the reference result of `v` at `target_ps`.
fn reference_key(
    env: &Env,
    v: &Variant,
    judge: &Judge,
    dir: &Path,
    view: Option<&str>,
    target_ps: u64,
) -> Result<cache::Key> {
    let cfg = cfg_at(env, &v.id, target_ps)?;
    let raw = dir.join("netlist-yosys.v");
    let p = crate::ref_synth::prepare_script(env.root, &cfg, &v.id, SCRIPT, &env.hd, dir, &raw)?;
    let mut libs = judge.libertys.clone();
    libs.push(p.lib_file.clone());
    let abc = env.yosys.with_file_name("yosys-abc");
    let sdc = read(&judge.sdc)?;
    let judged = judge_text(&sdc, &v.top, &cache::pin(&env.opensta), view);
    let mut tools = format!("{} {}", cache::pin(&env.yosys), cache::pin(&abc));
    // The script text of the key: for the Yosys reference the script and the same cut after the
    // mapping (a function of the script and of the code that cuts it); for the ABC speed
    // reference the script with its `-script` call and the edited ABC script, which holds the
    // period.
    let script_text = if env.o.reference == RefKind::AbcSpeed {
        tools = format!("abc-speed {tools} {}", cache::pin(&orfs_dir()?));
        abc_speed_key_text(
            &p.script,
            &dir.join("abc_speed.script"),
            &speed_script(target_ps)?,
        )?
    } else {
        format!(
            "{}\n{}",
            p.script,
            crate::ref_synth::before_buffering(&p.script)?
        )
    };
    Ok(cache::Key {
        design: v.id.clone(),
        target_ps,
        yosys: tools,
        script: cache::script_hash(&script_text, &p.constr, &read_files(&p), env.root, dir)?,
        liberty: cache::files_hash(&libs)?,
        judge: crate::place_eval::sha256_hex(judged.as_bytes()),
    })
}

/// The script text of the key of the ABC speed reference: the filled Yosys script with its
/// `-script` call, and the text of the edited ABC script, which holds the period.
fn abc_speed_key_text(yosys_script: &str, abc_file: &Path, abc_script: &str) -> Result<String> {
    Ok(format!(
        "{}\n{abc_script}",
        crate::ref_synth::with_abc_script_file(yosys_script, abc_file)?
    ))
}

/// The edited `abc_speed.script` of the pinned ORFS flow scripts at `target_ps`.
fn speed_script(target_ps: u64) -> Result<String> {
    let file = orfs_dir()?.join(crate::ref_synth::ORFS_ABC_SCRIPT);
    crate::ref_synth::abc_speed_script(&read(&file)?, target_ps)
}

/// The reference side: the script of Yosys, with the macros renamed to their view. The third
/// part is the run with the `abc` call cut after the mapping; the ABC speed reference has none.
fn reference_side(
    env: &Env,
    v: &Variant,
    dir: &Path,
    view: Option<&str>,
    target_ps: u64,
) -> Result<(Side, PathBuf, Option<Result<PathBuf>>)> {
    std::fs::create_dir_all(dir)?;
    let raw = dir.join("netlist-yosys.v");
    #[allow(
        clippy::disallowed_methods,
        reason = "a recorded run time, not a result"
    )]
    let start = std::time::Instant::now();
    let cfg = cfg_at(env, &v.id, target_ps)?;
    let speed = env.o.reference == RefKind::AbcSpeed;
    if speed {
        crate::ref_synth::run_with_abc_script(
            env.root,
            &env.yosys,
            &cfg,
            &v.id,
            &env.hd,
            dir,
            &raw,
            &speed_script(target_ps)?,
        )?;
    } else {
        crate::ref_synth::run_script(
            env.root, &env.yosys, &cfg, &v.id, SCRIPT, &env.hd, dir, &raw,
        )?;
    }
    let wall = start.elapsed().as_secs_f64();
    // The same script with the `abc` call cut after the mapping, in its own folder; the wall time
    // above is the full script only.
    let pre_dir = dir.join("before-buffering");
    let pre_raw = pre_dir.join("netlist-yosys.v");
    let design = &cfg.design[&v.id];
    let renamed = |raw: &Path, to: PathBuf| -> Result<PathBuf> {
        let mut text = read(raw)?;
        if !design.blackbox.is_empty() {
            let view = view.with_context(|| format!("{}: black boxes but no macro view", v.id))?;
            text = rename_blackboxes(&text, &design.blackbox, view)?;
        }
        std::fs::write(&to, text)?;
        Ok(to)
    };
    let netlist = renamed(&raw, dir.join("netlist.v"))?;
    // A failure of the second run leaves the final figures; the caller reports the missing one.
    let pre = (!speed).then(|| {
        (|| -> Result<PathBuf> {
            std::fs::create_dir_all(&pre_dir)?;
            crate::ref_synth::run_before_buffering(
                env.root, &env.yosys, &cfg, &v.id, &env.hd, &pre_dir, &pre_raw,
            )?;
            renamed(&pre_raw, pre_dir.join("netlist.v"))
        })()
        .context("the run of the script cut after the mapping, before buffering")
    });
    Ok((
        Side {
            wall_s: Some(wall),
            ..Side::default()
        },
        netlist,
        pre,
    ))
}

/// The constraint text that ORFS reads: the constraint file of the variant at `target_ps` in the
/// units of the library, with the driving cell and the load of the corpus flow (`kit_sdc`, as
/// `bench corpus pnr --flow orfs` writes it).
fn orfs_sdc(env: &Env, v: &Variant, target_ps: u64) -> Result<String> {
    orfs_sdc_of(&env.pkg, &env.buffering, v, target_ps)
}

/// [`orfs_sdc`] on the package `pkg` and the kit data `buffering`.
fn orfs_sdc_of(
    pkg: &Path,
    buffering: &crate::pulp::kit::BufferingKit,
    v: &Variant,
    target_ps: u64,
) -> Result<String> {
    let dir = v.package_dir(pkg)?;
    crate::pulp::timing::kit_sdc(
        &crate::pulp::sdc_overlay::package_sdc(&dir.join("asap7/default.sdc"), &v.id, Kit::Sky130)?,
        &buffering.sdc_units(Kit::Sky130),
        Some(target_ps),
    )
}

/// The job of ORFS for the synthesis stage of `v`, its constraint file and its output folder
/// (`dir/orfs`) set, and the text of that constraint file.
fn orfs_job(
    env: &Env,
    v: &Variant,
    dir: &Path,
    target_ps: u64,
) -> Result<(crate::ref_pnr::FullJob, String)> {
    let text = orfs_sdc(env, v, target_ps)?;
    let out = std::path::absolute(dir.join("orfs"))?;
    std::fs::create_dir_all(&out)?;
    let sdc = out.join("flow.sdc");
    std::fs::write(&sdc, &text)?;
    let mut job = pnr::synth_job(&env.pkg, v, env.o.threads, env.o.orfs_timeout_s, &sdc)?;
    job.out = out;
    Ok((job, text))
}

/// The reference side of the ORFS synthesis: from the cache when its key is unchanged (and not
/// `--fresh`), else the stage `1_synth` of ORFS run and its netlist judged, and stored.
fn cached_orfs_reference(
    env: &Env,
    v: &Variant,
    judge: &Judge,
    dir: &Path,
    target_ps: u64,
) -> Result<Side> {
    std::fs::create_dir_all(dir)?;
    let (job, sdc_text) = orfs_job(env, v, dir, target_ps)?;
    let run = || -> Result<(Side, String)> {
        let (mut side, netlist) = orfs_side(env, &job, dir)?;
        judge.measure(&mut side, &netlist, dir);
        let text = read(&netlist)?;
        let unknown = unknown_cells(&text, &judge.areas, KIT_CELL_PREFIX);
        if !unknown.is_empty() {
            side.failed.push(format!(
                "area: the netlist has {} cells that no Liberty file of the kit defines, first: {}",
                unknown.len(),
                unknown[0]
            ));
        }
        Ok((side, text))
    };
    let key = orfs_key(env, v, judge, &job, &sdc_text, target_ps);
    let cache_dir = env.root.join(cache::DIR);
    let key = match key {
        Ok(k) => k,
        Err(e) => {
            println!("note: reference cache not used: {e:#}");
            return run().map(|(s, _)| s);
        }
    };
    let (side, netlist, outcome) = cache::get_or_run(&cache_dir, &key, env.o.fresh, run)?;
    if outcome == cache::Outcome::Hit {
        println!("{}: reference reused from the cache", v.id);
        if let Err(e) = std::fs::write(dir.join("netlist.v"), netlist) {
            println!(
                "note: {}: netlist.v of the cached reference not written: {e}",
                v.id
            );
        }
    }
    Ok(side)
}

/// The key of the ORFS reference of `v` at `target_ps`: the pinned flow scripts (the store path
/// of `SC_ORFS`), the configuration and the constraint text of the run (`ref_pnr::orfs_key`,
/// which holds the paths of the pinned tools and the sources), the Liberty files and the judge.
/// The text `orfs` in the tool field keeps it apart from the keys of the Yosys script.
fn orfs_key(
    env: &Env,
    v: &Variant,
    judge: &Judge,
    job: &crate::ref_pnr::FullJob,
    sdc_text: &str,
    target_ps: u64,
) -> Result<cache::Key> {
    let orfs = orfs_dir()?;
    let sdc = read(&judge.sdc)?;
    let judged = judge_text(&sdc, &v.top, &cache::pin(&env.opensta), None);
    let rtl = cache::files_hash(&crate::pulp::pnr::rtl_files(&env.pkg, v)?)?;
    Ok(orfs_key_of(&OrfsKeyInputs {
        design: &v.id,
        target_ps,
        orfs: &orfs,
        config_text: &job.config_text(env.root)?,
        sdc_text,
        rtl_hash: &rtl,
        liberty_hash: cache::files_hash(&judge.libertys)?,
        judged: &judged,
    }))
}

/// What the ORFS reference of a design depends on, as texts and hashes.
struct OrfsKeyInputs<'a> {
    design: &'a str,
    target_ps: u64,
    /// The pinned flow scripts (the store path).
    orfs: &'a Path,
    /// The `config.mk` of the run (with the paths of the pinned tools and the sources).
    config_text: &'a str,
    /// The constraint text the flow reads.
    sdc_text: &'a str,
    /// Hash of the contents of the sources and the headers they include.
    rtl_hash: &'a str,
    liberty_hash: String,
    /// The text of what judges the netlist.
    judged: &'a str,
}

/// The key of an ORFS reference: the run key of `ref_pnr::orfs_key` (flow scripts, configuration
/// and constraint text) with the contents of the RTL, the Liberty hash and the judge.
fn orfs_key_of(i: &OrfsKeyInputs) -> cache::Key {
    let run_key = crate::ref_pnr::orfs_key(i.orfs, i.config_text, i.sdc_text);
    cache::Key {
        design: i.design.to_owned(),
        target_ps: i.target_ps,
        yosys: format!("orfs {}", cache::pin(i.orfs)),
        script: crate::place_eval::sha256_hex(format!("{run_key}\nrtl={}", i.rtl_hash).as_bytes()),
        liberty: i.liberty_hash.clone(),
        judge: crate::place_eval::sha256_hex(i.judged.as_bytes()),
    }
}

/// The prefix of the cell names of the sky130 HD library.
const KIT_CELL_PREFIX: &str = "sky130_fd_sc_hd__";

/// The instances of `netlist` whose first word starts like a cell of the kit but is no cell of
/// `cells`: the text reader of the area counts only the cells it knows, so a name it does not know
/// would be left out of the area and the cell count without a word.
fn unknown_cells(netlist: &str, cells: &LibCells, prefix: &str) -> Vec<String> {
    netlist
        .lines()
        .filter_map(|l| l.split_whitespace().next())
        .filter(|w| w.starts_with(prefix) && !cells.contains_key(*w))
        .map(str::to_owned)
        .collect()
}

/// The refusal of `--reference orfs` for a design with memory macros: the ORFS synthesis is run
/// on the RTL alone and reads no views of the macros.
fn refuse_macros(cfg: &Config, designs: &[String]) -> Result<()> {
    for id in designs {
        let d = cfg
            .design
            .get(id)
            .with_context(|| format!("{CONFIG}: no design `{id}`"))?;
        if !d.blackbox.is_empty() {
            bail!(
                "--reference orfs: design `{id}` has memory macros ({} black box patterns); the ORFS synthesis reads no macro views",
                d.blackbox.len()
            );
        }
    }
    Ok(())
}

/// The folder of the pinned OpenROAD-flow-scripts.
fn orfs_dir() -> Result<PathBuf> {
    std::env::var_os("SC_ORFS")
        .map(PathBuf::from)
        .context("SC_ORFS is not set (run inside `nix develop .#ref`)")
}

/// The ORFS side: the stage `1_synth` of the pinned flow, and the netlist it writes
/// (`1_2_yosys.v`; the wall time is the stage, which also writes its database).
fn orfs_side(env: &Env, job: &crate::ref_pnr::FullJob, dir: &Path) -> Result<(Side, PathBuf)> {
    let run = job.run(env.root, true)?;
    if let Some((stage, why)) = &run.failed {
        bail!("ORFS stage {stage} failed: {why}");
    }
    let wall: f64 = run.stages.iter().map(|s| s.measured.wall_s).sum();
    let made = run.results.join(ORFS_NETLIST);
    let netlist = dir.join("netlist.v");
    std::fs::copy(&made, &netlist).with_context(|| format!("ORFS wrote no {}", made.display()))?;
    Ok((
        Side {
            wall_s: Some(wall),
            ..Side::default()
        },
        netlist,
    ))
}

/// The netlist of the stage `1_synth` of ORFS in its results folder.
const ORFS_NETLIST: &str = "1_2_yosys.v";

/// The constraint text of the judge: the file of the package of `v` with the overlay of the
/// corpus, with the driving cell and load of the reference script.
fn judge_sdc_text(pkg: &Path, v: &Variant, driving_cell: &str, load_ff: f64) -> Result<String> {
    let file = v.package_dir(pkg)?.join("asap7/default.sdc");
    eval_sdc(
        &crate::pulp::sdc_overlay::package_sdc(&file, &v.id, Kit::Sky130)?,
        driving_cell,
        load_ff,
        Kit::Sky130,
    )
}

/// The libraries, the cells and the constraint file of design `v`, written into `dir`, and the
/// name of the view cell of its memory macro (when it has exactly one).
fn judge_of<'a>(
    env: &'a Env<'a>,
    v: &'a Variant,
    library: &str,
    dir: &Path,
) -> Result<(Judge<'a>, Option<String>)> {
    let lib = &env.cfg.library[library];
    let mut libertys = env.kit_libertys.clone();
    let mut view = None;
    let data = crate::pulp::macros::MacroData::builtin()?;
    if data.has_views(&v.id) {
        let views = data.views(&v.id, Kit::Sky130, &env.sc, &dir.join("views"))?;
        let names: Vec<&String> = views.files.keys().collect();
        if let [n] = names.as_slice() {
            view = Some((*n).clone());
        }
        libertys.extend(views.files.values().map(|f| f.1.clone()));
    }
    let mut areas = liberty_files_cells(&libertys)?;
    let paths: Vec<String> = env
        .kit_sclibs
        .iter()
        .map(|p| p.display().to_string())
        .collect();
    let libset = sc_db::LibSet::load("tt", &paths)
        .map_err(|d| anyhow::anyhow!("loading the kit library for the cell classes: {d}"))?;
    synth_area::assign_classes(&mut areas, &libset);
    let sdc_text = judge_sdc_text(&env.pkg, v, &lib.driving_cell, lib.load_ff)?;
    let sdc = dir.join("eval.sdc");
    std::fs::write(&sdc, sdc_text)?;
    Ok((
        Judge {
            env,
            top: &v.top,
            libertys,
            areas,
            sdc,
        },
        view,
    ))
}

/// Both sides at one target period: our flow and the reference script, each measured by the one
/// timer. `override_ps` is the period override of our flow (`None`: the period of the variant).
#[allow(clippy::too_many_arguments, reason = "one run of both flows")]
fn point_sides(
    env: &Env,
    v: &Variant,
    judge: &Judge,
    view: Option<&str>,
    dir: &Path,
    label: &str,
    override_ps: Option<u64>,
    target_ps: u64,
) -> (Side, OursRow, Side) {
    let id = &v.id;
    // Ours.
    println!("{label}: our flow");
    let (mut ours, ours_row, ours_netlist) = match ours_side(env, v, override_ps) {
        Ok(x) => x,
        Err(e) => {
            let mut side = Side::default();
            side.failed.push(format!("flow: {e:#}"));
            (side, empty_row(id), PathBuf::new())
        }
    };
    // A flow that did not end well, or a netlist that is not proved equivalent, has no result.
    if ours_row.status != crate::pulp::results::Status::Ok {
        ours.failed.push(format!(
            "flow: status {}, step {:?}: {}",
            ours_row.status.as_str(),
            ours_row.failed_step,
            ours_row.first_error.as_deref().unwrap_or("")
        ));
    }
    if let Some(e) = &ours_row.equiv
        && e.status != "equivalent"
    {
        ours.failed
            .push(format!("equiv: the check says `{}`", e.status));
    }
    if ours_netlist.is_file() {
        let d = dir.join("ours");
        match std::fs::create_dir_all(&d) {
            Ok(()) => {
                judge.measure(&mut ours, &ours_netlist, &d);
                add_classes(judge, &mut ours, &ours_netlist);
            }
            Err(e) => ours.failed.push(format!("timing: {}: {e}", d.display())),
        }
    }

    // The reference.
    println!("{label}: {}", env.reference_label());
    let rdir = dir.join("reference");
    let mut reference = Side::default();
    let got = match env.o.reference {
        RefKind::Yosys | RefKind::AbcSpeed => {
            cached_reference(env, v, judge, &rdir, view, target_ps)
        }
        RefKind::Orfs => cached_orfs_reference(env, v, judge, &rdir, target_ps),
    };
    match got {
        Ok(side) => reference = side,
        Err(e) => reference.failed.push(format!("synthesis: {e:#}")),
    }
    if reference.failed.is_empty() {
        add_classes(judge, &mut reference, &rdir.join("netlist.v"));
    }
    (ours, ours_row, reference)
}

/// One design.
fn design_row(env: &Env, id: &str) -> Result<Row> {
    let v = env
        .manifest
        .variant
        .iter()
        .find(|v| v.id == id)
        .with_context(|| format!("{MANIFEST}: no variant `{id}`"))?;
    let period = v
        .period_ps(Kit::Sky130, None)?
        .with_context(|| format!("{id}: no sky130 period"))?;
    let design = env
        .cfg
        .design
        .get(id)
        .with_context(|| format!("{CONFIG}: no design `{id}`"))?;
    if design.target_ps != period.ps || design.top != v.top {
        bail!(
            "{CONFIG}: design `{id}` has top {} and target_ps {}, the corpus variant {} and {}",
            design.top,
            design.target_ps,
            v.top,
            period.ps
        );
    }
    let loadavg_start = load_average();
    let dir = env.root.join("out/synth-compare").join(id);
    if dir.exists() {
        std::fs::remove_dir_all(&dir)?;
    }
    std::fs::create_dir_all(&dir)?;
    let (judge, view) = judge_of(env, v, &design.library, &dir)?;

    let plain = env.o.sweep.is_none();
    let factors = env.o.sweep.clone().unwrap_or_else(|| vec![1.0]);
    let targets = if plain {
        vec![period.ps]
    } else {
        sweep::targets(period.ps, &factors)?
    };
    let mut points = Vec::new();
    let mut at_design = None;
    for (factor, ps) in factors.iter().zip(&targets) {
        let pdir = if plain {
            dir.clone()
        } else {
            dir.join(format!("p{ps}"))
        };
        std::fs::create_dir_all(&pdir)?;
        let label = if plain {
            id.to_owned()
        } else {
            format!("{id} @ {ps} ps")
        };
        let override_ps = (!plain).then_some(*ps);
        let (ours, ours_row, reference) = point_sides(
            env,
            v,
            &judge,
            view.as_deref(),
            &pdir,
            &label,
            override_ps,
            *ps,
        );
        let remap = ours_row
            .outputs
            .get("remap")
            .and_then(sweep::RemapOutcome::from_output);
        if *ps == period.ps {
            at_design = Some((ours.clone(), ours_row, reference.clone()));
        }
        points.push(sweep::Point {
            factor: *factor,
            period_ps: *ps,
            ours,
            reference,
            remap,
        });
    }
    let (ours, ours_row, reference) = at_design.context("the sweep has no design period run")?;
    let sweep = (!plain).then(|| sweep::summarise(factors, points, period.ps));
    let r = ratios(&ours, &reference);
    Ok(Row {
        design_id: format!("pulp/{id}"),
        top: v.top.clone(),
        period_ps: period.ps,
        period_source: period.source,
        ours,
        reference,
        reference_label: Some(env.reference_label()),
        ratios: r,
        ours_status: ours_row.status.as_str().to_owned(),
        ours_failed_step: ours_row.failed_step.clone(),
        equiv: ours_row.equiv.clone(),
        sweep,
        loadavg_start,
        loadavg_end: load_average(),
    })
}

/// A row for a flow that did not start.
fn empty_row(id: &str) -> OursRow {
    OursRow {
        design_id: format!("pulp/{id}"),
        cells_estimate: 0,
        status: crate::pulp::results::Status::Error,
        failed_step: Some("flow".to_owned()),
        first_error: None,
        error_code: None,
        cells: None,
        flops: None,
        latches: None,
        clock_gates: None,
        area_um2: None,
        steps: Vec::new(),
        outputs: std::collections::BTreeMap::new(),
        wall_s: 0.0,
        cpu_s: 0.0,
        max_rss_mib: 0,
        sampled_peak_mib: 0,
        loadavg_start: String::new(),
        loadavg_end: String::new(),
        log_dir: String::new(),
        equiv: None,
        timing: None,
        buffering: None,
        clock_period_ps: None,
        period_source: None,
        constraint_files: Vec::new(),
        cpu_limit_s: None,
    }
}

/// The refusals of `--buffering`: the flow without buffering is no mode of this comparison, and
/// a record is the corpus default's.
fn check_buffering(o: &Options) -> Result<()> {
    if o.buffering == Buffering::Off {
        bail!(
            "--buffering takes full or logical: the flow without buffering is no mode of this comparison"
        );
    }
    if o.record && o.buffering != synth::DEFAULT_BUFFERING {
        bail!(
            "--record needs the default --buffering ({:?}): a recorded row is the corpus flow",
            synth::DEFAULT_BUFFERING
        );
    }
    Ok(())
}

/// `cargo xtask bench synth-compare`.
///
/// # Errors
/// A missing tool or input, or (after the table and the record are written) a side that failed.
#[allow(
    clippy::disallowed_methods,
    reason = "the stamp of the record names when it ran; no result reads it"
)]
pub(crate) fn run(root: &Path, o: &Options) -> Result<()> {
    check_buffering(o)?;
    if o.record && !o.sets.is_empty() {
        bail!("--record does not take --set: a recorded run uses the default knobs");
    }
    if o.record {
        crate::benchmarks::require_recordable(root)?;
    }
    let orfs = match o.reference {
        // The ABC speed script is read from the pinned flow scripts; a missing SC_ORFS is an
        // error.
        RefKind::Orfs | RefKind::AbcSpeed => Some(cache::pin(&orfs_dir()?)),
        RefKind::Yosys => None,
    };
    if o.reference == RefKind::Orfs && o.sweep.is_some() {
        bail!(
            "--sweep does not take --reference orfs: the synthesis of ORFS takes no period (its ABC script has no {{D}}), so the points would repeat one run"
        );
    }
    let designs: Vec<String> = if o.designs.is_empty() {
        DESIGNS.iter().map(|s| (*s).to_owned()).collect()
    } else {
        o.designs.clone()
    };
    let cfg: Config =
        toml::from_str(&read(&root.join(CONFIG))?).with_context(|| format!("bad {CONFIG}"))?;
    if o.reference == RefKind::Orfs {
        refuse_macros(&cfg, &designs)?;
    }
    let manifest = Manifest::parse(&read(&root.join(MANIFEST))?)?;
    let sc = crate::ref_designs::sc_binary(root)?;
    let kit = crate::pulp::kit::prepare(root, Kit::Sky130, &sc)?;
    let yosys = crate::reference::binary("Yosys", "SC_YOSYS", "bin/yosys")?;
    let opensta = crate::reference::binary("OpenSTA", "SC_OPENSTA", "bin/sta")?;
    let hd = crate::ref_synth::env_dir("SC_SKY130_HD")?;
    let env = Env {
        root,
        o,
        cfg,
        manifest,
        sc,
        yosys: yosys.clone(),
        opensta: opensta.clone(),
        hd,
        kit_libertys: kit.libertys.clone(),
        kit_sclibs: kit.sclibs.clone(),
        buffering: kit.buffering,
        orfs: orfs.clone(),
        pkg: crate::pulp::package()?,
    };
    let loadavg_start = load_average();
    let mut rows = Vec::new();
    let mut failures = Vec::new();
    for id in &designs {
        match design_row(&env, id) {
            Ok(r) => rows.push(r),
            Err(e) => failures.push(format!("{id}: {e:#}")),
        }
    }
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let (commit, dirty) = pnr::source_state(|args| git(root, args));
    let record = Record {
        schema_version: SCHEMA_VERSION,
        id: format!("{}-{TARGET}", utc_stamp(secs)),
        target_id: TARGET.to_owned(),
        kit: "sky130".to_owned(),
        timer: "OpenSTA".to_owned(),
        constraints: CONSTRAINTS.to_owned(),
        threads: o.threads,
        siliconcraft_commit: commit,
        siliconcraft_dirty: dirty,
        flake_lock_sha256: crate::place_eval::sha256_hex(
            &std::fs::read(root.join("flake.lock")).unwrap_or_default(),
        ),
        yosys: yosys.display().to_string(),
        opensta: opensta.display().to_string(),
        machine: machine(),
        loadavg_start,
        loadavg_end: load_average(),
        orfs,
        caveats: o.reference.caveats(),
        rows,
    };
    print!("\n{}", table(&record.rows));
    let text = format!("{}\n", serde_json::to_string_pretty(&record)?);
    let dir = root.join(if o.record { RESULTS_DIR } else { SCRATCH_DIR });
    let path = write_new(&dir, TARGET, &record.id, &text)?;
    println!(
        "wrote {}",
        path.strip_prefix(root).unwrap_or(&path).display()
    );
    let side_failures = side_failures(&record.rows);
    failures.extend(side_failures);
    if failures.is_empty() {
        Ok(())
    } else {
        bail!("{}", failures.join("\n"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn serial_link_package(tmp: &Path) -> Variant {
        let dir = tmp.join("serial_link/variants/default/asap7");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("default.sdc"),
            "set clk_period 500\ncreate_clock -name clk_sl -period $clk_period [get_ports clk_sl_i]\n\
             set_driving_cell -lib_cell INVx1_ASAP7_75t_R -pin Y [get_ports clk_sl_i]\nset_load 1.0 [all_outputs]\n",
        )
        .unwrap();
        Variant {
            id: "serial_link.default".into(),
            base: None,
            design: "D".into(),
            description: "d".into(),
            top: "t".into(),
            size: "20k".into(),
            cells: 20_000,
            period: "1.0 ns".into(),
            asap7_period_ps: Some(500),
            sky130_period_ps: None,
            sky130_period_source: None,
            sky130_min_ps: None,
            sky130_min_source: None,
            orfs_min_ps: None,
            orfs_min_source: None,
            pnr_relaxed_ps: None,
            pnr_relaxed_source: None,
            technologies: vec![],
            slang_args: vec![],
            macros: vec![],
            targets: vec!["pnr".into()],
            blocks: vec![],
        }
    }

    #[test]
    fn the_orfs_reference_constraint_text_has_the_overlay() {
        let tmp = tempfile::tempdir().unwrap();
        let v = serial_link_package(tmp.path());
        let kit = crate::pulp::kit::BufferingKit {
            buffers: vec![],
            site: String::new(),
            io_layers: crate::pulp::kit::IoLayers::default(),
            wire: crate::place_eval::WireRc::default(),
            tap: None,
            reference: None,
            place_density: 0.6,
        };
        let text = orfs_sdc_of(tmp.path(), &kit, &v, 6000).unwrap();
        assert!(
            text.contains("create_generated_clock -name clk_slow"),
            "{text}"
        );
        assert!(
            text.contains("[get_nets -hierarchical *clk_slow]"),
            "{text}"
        );
    }

    #[test]
    fn the_judge_constraint_text_has_the_overlay() {
        let tmp = tempfile::tempdir().unwrap();
        let v = serial_link_package(tmp.path());
        let text = judge_sdc_text(tmp.path(), &v, "sky130_fd_sc_hd__buf_2", 10.0).unwrap();
        assert!(
            text.contains("create_generated_clock -name clk_slow"),
            "{text}"
        );
        assert!(
            text.contains("[get_nets -hierarchical *clk_slow]"),
            "{text}"
        );
    }

    #[test]
    fn synth_compare_has_no_delay_map_option() {
        // The options hold no `delay_map` (this literal would not compile with one), and a row
        // of the corpus flow that ran no second map reads as before: the record of a side
        // never holds the columns of that step.
        let o = Options {
            designs: Vec::new(),
            threads: 2,
            equiv: false,
            equiv_time: None,
            cpu_limit_s: 10,
            record: false,
            sweep: None,
            fresh: false,
            reference: RefKind::Yosys,
            orfs_timeout_s: 7200,
            sets: Vec::new(),
            buffering: synth::DEFAULT_BUFFERING,
        };
        let f = ours_options(&o, "ibex.minimal", None, None).unwrap();
        assert!(!f.steps().contains(&"map_delay"));
        let json = serde_json::to_string(&side(90.0, 8.0, 100, 10.0)).unwrap();
        assert!(!json.contains("map_delay"), "{json}");
        let t = table(&[row()]);
        assert!(!t.contains("md cpu s") && !t.contains("md rss"), "{t}");
    }

    #[test]
    fn synth_compare_takes_the_buffering_of_the_corpus_default() {
        let mut o = Options {
            designs: Vec::new(),
            threads: 2,
            equiv: false,
            equiv_time: None,
            cpu_limit_s: 10,
            record: false,
            sweep: None,
            fresh: false,
            reference: RefKind::Yosys,
            orfs_timeout_s: 7200,
            sets: Vec::new(),
            buffering: synth::DEFAULT_BUFFERING,
        };
        let f = ours_options(&o, "ibex.minimal", None, None).unwrap();
        assert_eq!(f.buffering, synth::DEFAULT_BUFFERING);
        assert_eq!(
            f.steps().contains(&"buffer"),
            synth::DEFAULT_BUFFERING == Buffering::Full
        );
        // The logical mode runs the logical trees and no trial placement.
        o.buffering = Buffering::Logical;
        let f = ours_options(&o, "ibex.minimal", None, None).unwrap();
        assert!(f.steps().contains(&synth::TREES_LOGICAL), "{:?}", f.steps());
        assert!(!f.steps().contains(&"buffer"));
        // The netlist is kept without the trial placement: no `--signoff`, which writes it.
        assert!(!f.signoff && f.keep_netlist);
        o.buffering = Buffering::Full;
        let f = ours_options(&o, "ibex.minimal", None, None).unwrap();
        assert!(f.signoff && !f.keep_netlist);
        o.buffering = Buffering::Logical;
        // The flow without buffering is no mode of this comparison, and a record is the default's.
        o.buffering = Buffering::Off;
        let e = format!("{:#}", run(Path::new("/nonexistent"), &o).unwrap_err());
        assert!(e.contains("--buffering"), "{e}");
        o.buffering = Buffering::Logical;
        o.record = true;
        let e = format!("{:#}", run(Path::new("/nonexistent"), &o).unwrap_err());
        assert!(e.contains("--record") && e.contains("--buffering"), "{e}");
    }

    #[test]
    fn the_set_options_reach_the_corpus_flow_and_a_record_refuses_them() {
        let o = Options {
            designs: Vec::new(),
            threads: 2,
            equiv: false,
            equiv_time: None,
            cpu_limit_s: 10,
            record: false,
            sweep: None,
            fresh: false,
            reference: RefKind::Yosys,
            orfs_timeout_s: 7200,
            sets: vec!["synth.dont_use=[\"b\"]".into(), "map.x=1".into()],
            buffering: synth::DEFAULT_BUFFERING,
        };
        let f = ours_options(&o, "ibex.minimal", Some(9000), None).unwrap();
        assert_eq!(f.extra_sets, o.sets);
        assert_eq!(f.variants, ["ibex.minimal"]);
        assert_eq!(f.period_ps, Some(9000));
        let rec = Options { record: true, ..o };
        let e = format!("{:#}", run(Path::new("/nonexistent"), &rec).unwrap_err());
        assert!(e.contains("--record does not take --set"), "{e}");
    }

    #[test]
    fn the_record_carries_the_figures_before_and_after_buffering() {
        let mut areas = LibCells::new();
        crate::synth_area::liberty_cells(
            "cell (\"sky130_fd_sc_hd__dfxtp_1\") {\n  area : 20;\n  ff (IQ, IQN) {\n  }\n}\n\
             cell (\"sky130_fd_sc_hd__buf_4\") {\n  area : 7.5;\n}\n\
             cell (\"sky130_fd_sc_hd__inv_1\") {\n  area : 4;\n}\n",
            &mut areas,
        );
        let pre = "module t (a);\n  sky130_fd_sc_hd__dfxtp_1 q (.D(a));\n  sky130_fd_sc_hd__inv_1 g (.A(a));\nendmodule\n";
        let post = pre.replace(
            "endmodule",
            "  sky130_fd_sc_hd__buf_4 b (.A(a));\nendmodule",
        );
        let m = map_netlist_of(pre, &areas).unwrap();
        let f = map_netlist_of(&post, &areas).unwrap();
        assert_eq!((m.cells, m.flops), (2, 1));
        assert!((m.area_um2 - 24.0).abs() < 1e-9 && (f.area_um2 - 31.5).abs() < 1e-9);
        let dir = tempfile::tempdir().unwrap();
        let pre_file = dir.path().join("pre.v");
        std::fs::write(&pre_file, pre).unwrap();
        let mut r = row();
        r.reference.area_um2 = Some(f.area_um2);
        record_map_netlist(&mut r.reference, &pre_file, &areas);
        assert_eq!(r.reference.map_netlist.as_ref(), Some(&m));
        assert_eq!(r.reference.area_um2, Some(f.area_um2));
        let json = serde_json::to_string(&r).unwrap();
        assert!(
            json.contains("\"map_netlist\":{\"area_um2\":24.0,\"cells\":2,\"flops\":1}"),
            "{json}"
        );
        assert!(json.contains("\"area_um2\":31.5"), "{json}");
        let t = table(&[r]);
        assert!(t.contains("ref area before buffering"), "{t}");
    }

    fn side(area: f64, path: f64, cells: u64, wall: f64) -> Side {
        Side {
            area_um2: Some(area),
            cells: Some(cells),
            critical_path_ns: Some(path),
            wall_s: Some(wall),
            ..Side::default()
        }
    }

    fn row() -> Row {
        let (ours, reference) = (side(90.0, 8.0, 100, 10.0), side(100.0, 10.0, 200, 5.0));
        Row {
            design_id: "pulp/x.y".into(),
            top: "x".into(),
            period_ps: 13000,
            period_source: "s".into(),
            ratios: ratios(&ours, &reference),
            ours,
            reference,
            reference_label: None,
            ours_status: "ok".into(),
            ours_failed_step: None,
            equiv: None,
            sweep: None,
            loadavg_start: "1 1 1".into(),
            loadavg_end: "1 1 1".into(),
        }
    }

    #[test]
    fn a_ratio_is_ours_over_the_reference_and_absent_without_either() {
        assert_eq!(ratio(Some(9.0), Some(10.0)), Some(0.9));
        assert_eq!(ratio(None, Some(10.0)), None);
        assert_eq!(ratio(Some(1.0), None), None);
        // A reference of zero has no ratio, and is not an infinity.
        assert_eq!(ratio(Some(1.0), Some(0.0)), None);
        let r = row().ratios;
        assert_eq!(r.area, Some(0.9));
        assert_eq!(r.critical_path, Some(0.8));
        assert_eq!(r.cells, Some(0.5));
        assert_eq!(r.wall, Some(2.0));
        let mut failed = row();
        failed.reference.critical_path_ns = None;
        assert_eq!(ratios(&failed.ours, &failed.reference).critical_path, None);
    }

    #[test]
    fn the_wall_time_of_ours_is_the_synthesis_steps_only() {
        let step = |name: &str, wall_s: f64| synth::StepRow {
            step: name.to_owned(),
            status: crate::pulp::results::Status::Ok,
            wall_s,
            cpu_s: 0.0,
            max_rss_mib: 0,
            sampled_peak_mib: 0,
            exit_code: Some(0),
            signal: None,
            first_error: None,
            loadavg: None,
            phases: Vec::new(),
            output_bytes: None,
        };
        let mut r = empty_row("x.y");
        r.steps = vec![
            step("elaborate", 1.0),
            step("map", 2.0),
            step("buffer", 4.0),
            step("equiv", 100.0),
            step("timing_correlate", 50.0),
        ];
        assert!((synthesis_wall_s(&r) - 7.0).abs() < 1e-12);
    }

    fn key_inputs() -> OrfsKeyInputs<'static> {
        OrfsKeyInputs {
            design: "a.b",
            target_ps: 10_000,
            orfs: Path::new("/nix/store/orfs-1"),
            config_text: "export TOP = t\nexport VERILOG_FILES = /r/a.sv\n",
            sdc_text: "create_clock -period 10 clk\n",
            rtl_hash: "rtl1",
            liberty_hash: "lib1".to_owned(),
            judged: "judge1",
        }
    }

    #[test]
    fn every_input_of_the_orfs_run_is_in_its_cache_key() {
        let base = orfs_key_of(&key_inputs());
        assert!(base.yosys.starts_with("orfs "), "{}", base.yosys);
        assert_eq!(base.id(), orfs_key_of(&key_inputs()).id());
        let changed: Vec<(&str, OrfsKeyInputs)> = vec![
            (
                "design",
                OrfsKeyInputs {
                    design: "a.c",
                    ..key_inputs()
                },
            ),
            (
                "period",
                OrfsKeyInputs {
                    target_ps: 9_000,
                    ..key_inputs()
                },
            ),
            (
                "flow scripts",
                OrfsKeyInputs {
                    orfs: Path::new("/nix/store/orfs-2"),
                    ..key_inputs()
                },
            ),
            (
                "config text",
                OrfsKeyInputs {
                    config_text: "export TOP = t\nexport VERILOG_FILES = /r/b.sv\n",
                    ..key_inputs()
                },
            ),
            (
                "constraint text",
                OrfsKeyInputs {
                    sdc_text: "create_clock -period 9 clk\n",
                    ..key_inputs()
                },
            ),
            (
                "rtl contents",
                OrfsKeyInputs {
                    rtl_hash: "rtl2",
                    ..key_inputs()
                },
            ),
            (
                "liberty",
                OrfsKeyInputs {
                    liberty_hash: "lib2".to_owned(),
                    ..key_inputs()
                },
            ),
            (
                "judge",
                OrfsKeyInputs {
                    judged: "judge2",
                    ..key_inputs()
                },
            ),
        ];
        for (what, i) in &changed {
            assert_ne!(orfs_key_of(i).id(), base.id(), "{what} is not in the key");
        }
        // The folders of the run are not in it: the same inputs from another work folder.
        let moved = OrfsKeyInputs {
            config_text: "export TOP = t\nexport VERILOG_FILES = /r/a.sv\nexport WORK_HOME = /elsewhere\n",
            ..key_inputs()
        };
        assert_eq!(orfs_key_of(&moved).id(), base.id());
    }

    #[test]
    fn a_cell_name_of_the_kit_that_the_liberty_files_lack_is_found() {
        let mut cells = LibCells::new();
        crate::synth_area::liberty_cells(
            "cell (\"sky130_fd_sc_hd__inv_1\") {\n  area : 4;\n}\n",
            &mut cells,
        );
        let nl = "module top (a);\n  sky130_fd_sc_hd__inv_1 g (.A(a));\n  \
                  sky130_fd_sc_hd__nosuch_9 h (.A(a));\n  other u (.a(a));\nendmodule\n";
        assert_eq!(
            unknown_cells(nl, &cells, KIT_CELL_PREFIX),
            vec!["sky130_fd_sc_hd__nosuch_9".to_owned()]
        );
        let known = unknown_cells(&nl.replace("nosuch_9", "inv_1"), &cells, KIT_CELL_PREFIX);
        assert_eq!(known, Vec::<String>::new());
    }

    #[test]
    fn the_orfs_reference_is_refused_for_a_design_with_memory_macros() {
        let root = crate::xtask_dir().join("..");
        let cfg: Config =
            toml::from_str(&std::fs::read_to_string(root.join(CONFIG)).unwrap()).unwrap();
        refuse_macros(&cfg, &["ibex.minimal".to_owned()]).unwrap();
        let e = refuse_macros(
            &cfg,
            &[
                "ibex.minimal".to_owned(),
                "snitch_cluster.minimal".to_owned(),
            ],
        )
        .unwrap_err()
        .to_string();
        assert!(e.contains("snitch_cluster.minimal"), "{e}");
        assert!(e.contains("memory macros"), "{e}");
    }

    #[test]
    fn the_orfs_label_names_the_pinned_flow_scripts() {
        let l = RefKind::Orfs.label(Some("/nix/store/abc-source"));
        assert!(l.contains("/nix/store/abc-source"), "{l}");
        assert!(!RefKind::Yosys.label(None).contains("ORFS"));
    }

    #[test]
    fn the_abc_speed_reference_has_its_own_label_and_caveats() {
        let l = RefKind::AbcSpeed.label(None);
        assert!(l.contains("ABC speed script with the target period"), "{l}");
        assert!(!l.contains("ORFS") && !l.contains("Yosys+ABC"), "{l}");
        assert_ne!(l, RefKind::Yosys.label(None));
        let p = RefKind::AbcSpeed.label(Some("/nix/store/abc-source"));
        assert!(
            p.contains("/nix/store/abc-source") && p.starts_with(&l),
            "{p}"
        );
        assert_ne!(l, RefKind::Orfs.label(None));
        let c = RefKind::AbcSpeed.caveats().join("\n");
        for must in [
            "abc_speed.script",
            "&nf",
            "upsize",
            "dnsize",
            "{D}",
            "not the ORFS synthesis stage",
            "does not change the mapping",
            "stime -c; upsize -D <p> -c; dnsize -D <p> -c",
        ] {
            assert!(c.contains(must), "{must}");
        }
        assert_ne!(RefKind::AbcSpeed.caveats(), RefKind::Yosys.caveats());
    }

    #[test]
    fn the_abc_speed_key_covers_the_script_text_and_the_period() {
        let dir = Path::new("/run/d");
        let root = Path::new("/root");
        let file = dir.join("abc_speed.script");
        let yosys = "read_liberty x\nabc -D 5000 -constr c -liberty l\nopt_clean\n";
        let src = "&nf\nupsize\ndnsize\n";
        let hash = |abc: &str| {
            let text = abc_speed_key_text(yosys, &file, abc).unwrap();
            cache::script_hash(&text, "c", &[], root, dir).unwrap()
        };
        let a = crate::ref_synth::abc_speed_script(src, 5000).unwrap();
        let b = crate::ref_synth::abc_speed_script(src, 4500).unwrap();
        let c =
            crate::ref_synth::abc_speed_script(&src.replace("dnsize", "dnsize -c"), 5000).unwrap();
        // The text of the key holds the edited ABC script and the `-script` call.
        let text = abc_speed_key_text(yosys, &file, &a).unwrap();
        assert!(
            text.contains(&a) && text.contains("-script /run/d/abc_speed.script"),
            "{text}"
        );
        assert_eq!(hash(&a), hash(&a));
        assert_ne!(hash(&a), hash(&b), "the period in the ABC script");
        assert_ne!(hash(&a), hash(&c), "the script text");
    }

    #[test]
    fn the_orfs_caveats_state_its_own_constraints_script_and_wall_time() {
        let t = ORFS_CAVEATS.join("\n");
        for must in [
            "ABC_DRIVER_CELL sky130_fd_sc_hd__buf_1",
            "ABC_LOAD_IN_FF 5",
            "buffer -c; upsize -c; dnsize -c",
            "no {D} term",
            "1_synth",
        ] {
            assert!(t.contains(must), "{must}");
        }
    }

    #[test]
    fn the_evaluation_constraints_have_the_driver_and_load_of_the_reference_script() {
        let sdc = "set clk_period 1000\ncreate_clock -name clk -period $clk_period [get_ports clk_i]\n\
                   set_input_delay 100 -clock clk [get_ports a]\n\
                   set_driving_cell -lib_cell INVx1_ASAP7_75t_R -pin Y [get_ports a]\n\
                   set_load 1.0 [all_outputs]\n";
        let t = eval_sdc(sdc, "sky130_fd_sc_hd__buf_2", 10.0, Kit::Sky130).unwrap();
        assert!(t.contains("-lib_cell sky130_fd_sc_hd__buf_2 -pin X"), "{t}");
        // 10 fF in the pF of the library.
        assert!(t.contains("set_load 0.01 [all_outputs]"), "{t}");
        // Clock 10 us (the unit of the library is ns), io delay 0.
        assert!(t.contains("set clk_period 10000\n"), "{t}");
        assert!(t.contains("set_input_delay 0 "), "{t}");
        assert!(!t.contains("INVx1"), "{t}");
        // A file without the driver or the load, or a driver that is not a buffer, is refused.
        let e = eval_sdc(
            "create_clock -period 1 [get_ports c]\n",
            "sky130_fd_sc_hd__buf_2",
            10.0,
            Kit::Sky130,
        )
        .unwrap_err();
        assert!(e.to_string().contains("no set_driving_cell"), "{e}");
        let e = eval_sdc(sdc, "sky130_fd_sc_hd__inv_2", 10.0, Kit::Sky130).unwrap_err();
        assert!(e.to_string().contains("not a plain buffer"), "{e}");
    }

    #[test]
    fn the_longest_path_is_by_delay_not_by_slack() {
        // A half-cycle path (a clock gate latch launched at the falling edge, 5000 ns) has the
        // least slack and a short delay; the longer full-cycle path is the critical one.
        let out = "SC_PATHS_BEGIN\n\
Startpoint: g (negative level-sensitive latch clocked by clk)\n\
Endpoint: c (rising clock gating-check end-point clocked by clk)\n\
Path Group: gated clock\n\
   5000.000000 5000.000000 clock clk (fall edge)\n\
   5000.360352 5000.360352   data arrival time\n\
   4999.639648   slack (MET)\n\
\n\
Startpoint: a (rising edge-triggered flip-flop clocked by clk)\n\
Endpoint: b (rising edge-triggered flip-flop clocked by clk)\n\
Path Group: clk\n\
      0.000000 0.000000 clock clk (rise edge)\n\
     12.500000 12.500000   data arrival time\n\
   9987.000000   slack (MET)\n\
SC_PATHS_END\n";
        let (p, full) = longest_setup_path(out, 1.0).unwrap();
        assert!((p.path_delay_ns - 12.5).abs() < 1e-9, "{p:?}");
        assert_eq!(p.startpoint.as_deref(), Some("a"));
        assert!(!full);
        let e = longest_setup_path("nothing", 1.0).unwrap_err();
        assert!(e.to_string().contains("no path block"), "{e}");
        let s = delay_script(
            &[PathBuf::from("a.lib"), PathBuf::from("b.lib")],
            Path::new("n.v"),
            "top",
            Path::new("c.sdc"),
        );
        assert!(
            s.contains("read_liberty b.lib\nread_verilog n.v\nlink_design top\nread_sdc c.sdc"),
            "{s}"
        );
        assert!(s.contains("-unique_paths_to_endpoint"), "{s}");
    }

    #[test]
    fn the_judge_text_follows_the_script_the_constraints_the_timer_and_the_view() {
        let base = judge_text("sdc", "top", "/nix/store/sta", Some("v"));
        assert!(base.contains("report_checks -path_delay max"), "{base}");
        assert!(
            base.contains(&format!("-group_path_count {PATHS_PER_GROUP}")),
            "{base}"
        );
        for other in [
            judge_text("sdc2", "top", "/nix/store/sta", Some("v")),
            judge_text("sdc", "top2", "/nix/store/sta", Some("v")),
            judge_text("sdc", "top", "/nix/store/sta2", Some("v")),
            judge_text("sdc", "top", "/nix/store/sta", None),
        ] {
            assert_ne!(base, other);
        }
    }

    #[test]
    fn black_box_instances_are_renamed_to_the_view() {
        let nl = "module top (a);\n  \\tc_sram_blackbox$p1  \\u0.m (.a(a));\n  \\tc_sram_blackbox$p2 \\u1.m (.a(a));\n  \\other  x (.a(a));\nendmodule\n";
        let out = rename_blackboxes(nl, &["tc_sram_blackbox$*".to_owned()], "snitch_sram").unwrap();
        assert_eq!(out.matches("snitch_sram ").count(), 2, "{out}");
        assert!(!out.contains("tc_sram_blackbox"), "{out}");
        assert!(out.contains("\\other  x"), "{out}");
        let e = rename_blackboxes(nl, &["nothing$*".to_owned()], "v").unwrap_err();
        assert!(e.to_string().contains("no instance"), "{e}");
        let e = rename_blackboxes(nl, &["a*b".to_owned()], "v").unwrap_err();
        assert!(e.to_string().contains("not `<name>*`"), "{e}");
    }

    #[test]
    fn the_table_shows_both_sides_the_ratios_the_verdict_and_the_failures() {
        let mut r = row();
        r.reference.failed.push("timing: boom".to_owned());
        r.reference.critical_path_ns = None;
        r.ratios = ratios(&r.ours, &r.reference);
        let t = table(&[r]);
        assert!(t.contains("x.y"), "{t}");
        assert!(t.contains("0.900"), "{t}");
        assert!(t.contains("not checked"), "{t}");
        assert!(t.contains("FAILED pulp/x.y reference: timing: boom"), "{t}");
    }

    #[test]
    fn a_record_round_trips_and_its_name_is_checked() {
        let rec = Record {
            schema_version: SCHEMA_VERSION,
            id: format!("20261109T000000Z-{TARGET}"),
            target_id: TARGET.to_owned(),
            kit: "sky130".into(),
            timer: "OpenSTA".into(),
            constraints: CONSTRAINTS.into(),
            threads: 8,
            siliconcraft_commit: "c".into(),
            siliconcraft_dirty: false,
            flake_lock_sha256: "f".into(),
            yosys: "y".into(),
            opensta: "s".into(),
            machine: machine(),
            loadavg_start: "1 1 1".into(),
            loadavg_end: "1 1 1".into(),
            orfs: None,
            caveats: vec!["c".into()],
            rows: vec![row()],
        };
        let text = serde_json::to_string_pretty(&rec).unwrap();
        let name = PathBuf::from(format!("{TARGET}/{}.json", rec.id));
        assert_eq!(validate(&name, &text).unwrap(), rec);
        let e = validate(Path::new("other/x.json"), &text).unwrap_err();
        assert!(e.to_string().contains("its content names"), "{e}");
        let bad = text.replace("\"schema_version\": 1", "\"schema_version\": 2");
        let e = validate(&name, &bad).unwrap_err();
        assert!(e.to_string().contains("schema version 2"), "{e}");
        let e = validate(&name, "{}").unwrap_err();
        assert!(e.to_string().contains("not a synth-compare record"), "{e}");
    }

    /// The design entries of `bench/reference/synth.toml` are the corpus variants: the top and the
    /// period of the variant, and a black box list exactly when the variant has macros.
    #[test]
    fn the_design_entries_are_the_corpus_variants_with_their_periods() {
        let root = crate::xtask_dir().join("..");
        let cfg: Config =
            toml::from_str(&std::fs::read_to_string(root.join(CONFIG)).unwrap()).unwrap();
        let m = Manifest::parse(&std::fs::read_to_string(root.join(MANIFEST)).unwrap()).unwrap();
        for id in DESIGNS {
            let d = cfg
                .design
                .get(id)
                .unwrap_or_else(|| panic!("no design {id}"));
            let v = m.variant.iter().find(|v| v.id == id).unwrap();
            assert_eq!(d.pulp.as_deref(), Some(id), "{id}");
            assert_eq!(d.top, v.top, "{id}");
            assert_eq!(Some(d.target_ps), v.sky130_period_ps, "{id}");
            assert_eq!(d.library, "sky130_hd", "{id}");
            let macros: Vec<String> = v.macros.clone();
            assert_eq!(d.blackbox, macros, "{id}");
        }
    }

    /// The reference script reads a corpus variant as the package does: the file list, the
    /// options of the package and of the variant.
    #[test]
    #[ignore = "needs SC_PULP_BENCH (nix develop .#ref), which the default shell of CI does not set"]
    fn the_reference_reads_a_variant_with_the_options_of_the_package_and_the_variant() {
        let root = crate::xtask_dir().join("..");
        let cfg: Config =
            toml::from_str(&std::fs::read_to_string(root.join(CONFIG)).unwrap()).unwrap();
        let d = &cfg.design["cvfpu.full"];
        let i = crate::ref_synth::inputs(&root, d, &crate::ref_synth::env_dir, &root).unwrap();
        assert!(i.sources.len() > 10, "{}", i.sources.len());
        assert!(
            i.options.iter().any(|o| o == "--compat-mode"),
            "{:?}",
            i.options
        );
        assert!(
            i.options.iter().any(|o| o == "--ignore-assertions"),
            "{:?}",
            i.options
        );
        assert!(
            i.options.iter().any(|o| o.starts_with("-I ")),
            "{:?}",
            i.options
        );
    }

    /// The script of the macro design keeps the macros as black boxes after the read.
    #[test]
    fn the_script_keeps_the_macros_as_black_boxes_after_the_read() {
        let root = crate::xtask_dir().join("..");
        let cfg: Config =
            toml::from_str(&std::fs::read_to_string(root.join(CONFIG)).unwrap()).unwrap();
        let d = &cfg.design["cvfpu.full"];
        let s = &cfg.design["snitch_cluster.minimal"];
        let lib = &cfg.library[&s.library];
        let text = crate::ref_synth::fill(
            &std::fs::read_to_string(root.join(SCRIPT)).unwrap(),
            s,
            lib,
            &crate::ref_synth::Paths {
                sources: &[],
                options: &[],
                lib: Path::new("l.lib"),
                constr_file: Path::new("c.txt"),
                out: Path::new("o.v"),
                golden_map: Path::new("g.v"),
            },
        )
        .unwrap();
        let read = text.find("read_slang").unwrap();
        let bb = text.find("blackbox N:tc_sram_blackbox$*").unwrap();
        let hier = text.find("hierarchy -check").unwrap();
        assert!(read < bb && bb < hier, "{text}");
        // A design without macros has no such line.
        let plain = crate::ref_synth::fill(
            &std::fs::read_to_string(root.join(SCRIPT)).unwrap(),
            d,
            lib,
            &crate::ref_synth::Paths {
                sources: &[],
                options: &[],
                lib: Path::new("l.lib"),
                constr_file: Path::new("c.txt"),
                out: Path::new("o.v"),
                golden_map: Path::new("g.v"),
            },
        )
        .unwrap();
        assert!(!plain.contains("blackbox"), "{plain}");
    }

    #[test]
    fn a_sweep_row_round_trips_and_its_table_and_failures_name_the_target() {
        let mut slow = side(120.0, 6.0, 100, 1.0);
        slow.failed
            .push("equiv: the check says `differs`".to_owned());
        let sw = sweep::summarise(
            vec![0.5, 1.0],
            vec![
                sweep::Point {
                    factor: 0.5,
                    period_ps: 6500,
                    ours: slow,
                    reference: side(100.0, 6.0, 200, 1.0),
                    remap: None,
                },
                sweep::Point {
                    factor: 1.0,
                    period_ps: 13_000,
                    ours: row().ours,
                    reference: row().reference,
                    remap: None,
                },
            ],
            13_000,
        );
        let mut r = row();
        r.sweep = Some(sw);
        let back: Row = serde_json::from_str(&serde_json::to_string(&r).unwrap()).unwrap();
        assert_eq!(back, r);
        // A row without a sweep has no `sweep` member (the records of before stay valid).
        assert!(!serde_json::to_string(&row()).unwrap().contains("sweep"));
        let t = table(&[r]);
        assert!(t.contains("x.y: period sweep"), "{t}");
        assert!(
            t.contains("FAILED pulp/x.y (target 6500 ps) ours: equiv"),
            "{t}"
        );
    }

    #[test]
    fn class_areas_name_the_area_that_no_class_covers() {
        let mut t = synth_area::Totals {
            cells: 5,
            area: 100.0,
            ..synth_area::Totals::default()
        };
        t.classes.insert("flop", (2, 60.0));
        t.classes.insert("inverter", (1, 10.0));
        let c = class_areas(&t);
        assert_eq!(c["flop"].cells, 2);
        // Two cells of 30 um2 are in no class (a macro view the kit library does not describe).
        assert_eq!(c["unclassified"].cells, 2);
        assert!((c["unclassified"].area_um2 - 30.0).abs() < 1e-9);
        // Nothing left over, nothing named.
        t.cells = 3;
        t.area = 70.0;
        assert!(!class_areas(&t).contains_key("unclassified"));
    }
}
