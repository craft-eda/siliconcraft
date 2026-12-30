//! `cargo xtask bench timing-correlate --predict`: how well each synthesis-time timing model
//! predicts the placed result (plan `synth-wire-timing`, section 3).
//!
//! The prediction is the netlist of the step `remap` of a graded run (`bench corpus pnr
//! --front-at`, which keeps that checkpoint with `--keep-steps uniquify,remap,repair`) timed by the
//! timer under each candidate model: the cell rule (NLDM tables, or the fitted line of the gain
//! mode), the wire (none, or the Steiner trees of the trial placement) and the buffer rule
//! (none, the ideal tree of the gain mode, or the buffered-net model). The reference is the
//! final checkpoint of the same run (placed, legal), timed as the flow times it: NLDM tables,
//! the Steiner wire of the placement, the kit unit RC, ideal clocks. Pins are matched by
//! instance path and by (sink instance, logic driver, occurrence) through the buffers and
//! inverter pairs of both flows (`predict_match`), and each candidate is scored on the measures
//! that do not charge a bias common to all paths: rank correlation, the critical and the
//! violator sets, and the error after the design's median ratio is divided out.
//!
//! The timers are read in `sc_cmd_timing::predict` (a hidden harness entry, as `reference`). Every
//! candidate is a separate load of the checkpoint so one that fails (a trial placement without
//! the kit's `synth.wire.*` knobs) is a printed failure and the others go on. The numbers are
//! the same at any thread count; the cost columns are times and memory, read from the process.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use sc_cmd_timing::predict::{Candidate, Placement, Reading, read_many};
use serde::{Deserialize, Serialize};

use super::predict_match::{
    Axis, Matching, Measures, by_class, by_family, drift, match_sides, measures, shift_summary,
};
use super::role_error::{self, RoleStat, Sample, role_stat, samples};
use sc_cmd_timing::predict::RoleNet;

/// The suite folder of the records under `bench/results/`.
pub(crate) const SUITE: &str = "timing-predict";
/// The target of the records.
pub(crate) const TARGET: &str = "timing-predict-sky130";
/// The version of the record layout.
pub(crate) const SCHEMA_VERSION: u32 = 1;
const WORK_DIR: &str = "out/timing/predict";

/// The designs and the target of the reference run: the first target of each grade sweep
/// (`bench/corpus/grade.toml` lists the sweeps), tighter than the achieved period so the
/// repair runs to its end on the critical paths.
pub(crate) const DESIGNS: [(&str, u64); 3] = [
    ("ibex.minimal", 8000),
    ("cvfpu.fp32_fma", 20000),
    ("serial_link.default", 3500),
];

/// The points of the measurement of the error at the role nets (`datapath.timer_error`): none of
/// the three designs above, which are the designs of the paired fronts. They run only when named
/// with `--design NAME` (every point of the design) or `--design NAME@PS` (one point).
///
/// Each design has a loose point and tight points. The loose one is the synthesis period of
/// `bench/corpus/rtl-bench-periods.toml` (sky130 `period_ps`). Each tight point follows from the
/// one before it by one rule: the period less the least slack that the first timer gave a
/// role net at that point, less 300 ps (the margin the owner chose), so the first timer's own
/// worst role net would be at -300 ps if slack moved one for one with the period. The flow
/// closes timing again at the new period (the timing remap works to the period), so the slack
/// does not move one for one; the rule is applied again to the result. The least role slacks
/// were 2808.7 ps and 220.6 ps at the loose points of `cv32e40p.default` and `spi_host.default`
/// and 324.3 ps and 1406.0 ps at their first tight points.
pub(crate) const ROLE_DESIGNS: [(&str, u64); 8] = [
    ("cv32e40p.default", 14000),
    ("cv32e40p.default", 10891),
    ("cv32e40p.default", 10267),
    ("cv32e40p.default", 9716),
    ("spi_host.default", 11000),
    ("spi_host.default", 10479),
    ("spi_host.default", 8773),
    ("spi_host.default", 8126),
];

fn every_design() -> impl Iterator<Item = (&'static str, u64)> {
    DESIGNS.iter().chain(ROLE_DESIGNS.iter()).copied()
}

/// The steps of the flow whose checkpoints the runs keep for this bench: the netlist the
/// timing remap starts from and the one it ends with.
pub(crate) const KEEP: [&str; 3] = ["uniquify", "remap", "repair"];
/// The last step of a `--front-at` run: the placed, legal result. A run that stopped earlier
/// has no reference.
/// The step whose checkpoint is the first placed netlist before the setup repair (the design
/// rule repair after the second global placement).
const PLACED_STEP: &str = "repair";
const LAST_STEP: &str = "front_grt";
/// The step whose checkpoint is the prediction's netlist.
const PRED_STEP: &str = "remap";

/// One timing model of the bench: the rules by name (the key scheme of the metrics) and the
/// knobs and positions that make it.
struct Model {
    cell: &'static str,
    wire: &'static str,
    buffer: &'static str,
    delay_calc: &'static str,
    timing_wire: &'static str,
    buffered: &'static str,
    placement: Placement,
}

/// The candidates: the NLDM tables with no wire and no buffering;
/// the gain mode (the judge of the timing remap) with no wire; the buffered-net model with no
/// wire; and the gain mode on the Steiner wires of the trial placement.
const MODELS: [Model; 4] = [
    Model {
        cell: "nldm",
        wire: "none",
        buffer: "none",
        delay_calc: "correlate",
        timing_wire: "none",
        buffered: "off",
        placement: Placement::None,
    },
    Model {
        cell: "gain_line",
        wire: "none",
        buffer: "ideal_tree",
        delay_calc: "gain",
        timing_wire: "none",
        buffered: "off",
        placement: Placement::None,
    },
    Model {
        cell: "nldm",
        wire: "none",
        buffer: "buffered_net",
        delay_calc: "correlate",
        timing_wire: "none",
        buffered: "on",
        placement: Placement::None,
    },
    Model {
        cell: "gain_line",
        wire: "trial_steiner",
        buffer: "ideal_tree",
        delay_calc: "gain",
        timing_wire: "steiner",
        buffered: "off",
        placement: Placement::Trial,
    },
];

impl Model {
    fn id(&self) -> String {
        format!("{}.{}.{}", self.cell, self.wire, self.buffer)
    }

    fn candidate(&self) -> Candidate {
        Candidate {
            name: self.id(),
            knobs: vec![
                format!("timing.delay_calc=\"{}\"", self.delay_calc),
                format!("timing.wire=\"{}\"", self.timing_wire),
                format!("timing.buffered=\"{}\"", self.buffered),
            ],
            placement: self.placement,
        }
    }
}

/// The reference's own model: the flow's timer on the placed result.
fn reference_candidate() -> Candidate {
    Candidate {
        name: "reference".to_owned(),
        knobs: vec![
            "timing.delay_calc=\"correlate\"".to_owned(),
            "timing.wire=\"steiner\"".to_owned(),
            "timing.buffered=\"off\"".to_owned(),
        ],
        placement: Placement::Committed,
    }
}

/// What a run does besides measuring.
#[derive(Clone, Debug)]
pub(crate) struct Mode {
    /// Write the record.
    pub record: bool,
    /// A folder of an earlier `--front-at` sweep (`out/corpus/<stamp>-sc-frontat-sky130`)
    /// instead of the runs the bench starts.
    pub sweep: Option<PathBuf>,
    /// The design to run, empty for all.
    pub designs: Vec<String>,
    /// Threads of the timers and of the runs it starts.
    pub threads: usize,
}

/// The kept checkpoints of one run.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Run {
    /// The checkpoint of the prediction's step.
    pub pred: PathBuf,
    /// The checkpoint of the first placed netlist before the setup repair, when the run kept it.
    pub placed: Option<PathBuf>,
    /// The checkpoint of the step before the timing remap, when the run kept it.
    pub uniquify: Option<PathBuf>,
    /// The checkpoint of the last step that finished.
    pub reference: PathBuf,
    /// The step of the reference.
    pub reference_step: String,
    /// The `--set` knobs of the run (`NAME=VALUE`), without the thread count.
    pub sets: Vec<String>,
}

/// The first checkpoint file of a `run-<step>` folder.
fn checkpoint_in(run: &Path, step: &str) -> Option<PathBuf> {
    let dir = run.join(format!("run-{step}")).join("checkpoints");
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "sckpt"))
        .collect();
    files.sort();
    files.into_iter().next()
}

/// The kept run of `variant` at the target `ps` in a sweep folder `logs`
/// (`<logs>/<variant>/front-at-<ps>/t<threads>/run-<step>/checkpoints/*.sckpt`).
///
/// # Errors
/// No folder of the run, no checkpoint of the prediction's step, or none of another step (the
/// reference): the run did not keep them (`--keep-steps`) or stopped early.
pub(crate) fn find_run(logs: &Path, variant: &str, ps: u64) -> Result<Run> {
    let base = logs.join(variant).join(format!("front-at-{ps}"));
    let sets = std::fs::read_to_string(base.join("sets.txt"))
        .with_context(|| format!("no sets.txt in {}", base.display()))?
        .lines()
        .filter(|l| *l != "--set" && !l.is_empty() && !l.starts_with("run.threads="))
        .map(str::to_owned)
        .collect();
    let mut runs: Vec<PathBuf> = std::fs::read_dir(&base)
        .with_context(|| format!("no run folder {}", base.display()))?
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .is_some_and(|n| n.to_string_lossy().starts_with('t'))
        })
        .collect();
    runs.sort();
    for run in runs {
        let Some(pred) = checkpoint_in(&run, PRED_STEP) else {
            continue;
        };
        let mut steps: Vec<String> = std::fs::read_dir(&run)?
            .flatten()
            .filter_map(|e| {
                e.file_name()
                    .to_string_lossy()
                    .strip_prefix("run-")
                    .map(str::to_owned)
            })
            .filter(|s| s == LAST_STEP)
            .collect();
        steps.sort();
        for step in steps {
            if let Some(reference) = checkpoint_in(&run, &step) {
                return Ok(Run {
                    uniquify: checkpoint_in(&run, "uniquify"),
                    placed: checkpoint_in(&run, PLACED_STEP),
                    pred,
                    reference,
                    reference_step: step,
                    sets,
                });
            }
        }
    }
    bail!(
        "no kept checkpoints of `{PRED_STEP}` and of `{LAST_STEP}` (a run that stopped earlier has none) under {}: start the run with \
         `bench corpus pnr --front-at {ps} --variant {variant} --keep-steps {}`",
        base.display(),
        KEEP.join(",")
    )
}

/// Seconds of wall time and CPU time of the process, and its peak resident set in MiB.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq)]
pub(crate) struct Cost {
    pub wall_s: f64,
    pub cpu_s: f64,
    pub peak_rss_mib: f64,
}

/// CPU seconds (user and system) and the peak resident set of this process, from `/proc`.
fn process_usage() -> (f64, f64) {
    let cpu = std::fs::read_to_string("/proc/self/stat")
        .ok()
        .and_then(|s| {
            // The fields after the closing parenthesis of the command name; 14 and 15 are the
            // user and system time in clock ticks (100 per second on Linux).
            let rest = s.rsplit_once(')')?.1.split_whitespace().collect::<Vec<_>>();
            let t = |i: usize| rest.get(i)?.parse::<f64>().ok();
            Some((t(11)? + t(12)?) / 100.0)
        })
        .unwrap_or(0.0);
    let rss = std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|s| {
            s.lines()
                .find_map(|l| l.strip_prefix("VmHWM:"))
                .and_then(|v| v.split_whitespace().next()?.parse::<f64>().ok())
        })
        .map_or(0.0, |kb| kb / 1024.0);
    (cpu, rss)
}

/// Reads one candidate on a checkpoint, with its cost.
#[allow(
    clippy::disallowed_methods,
    reason = "a benchmark reports wall time; no result depends on it"
)]
fn read_one(
    ckpt: &Path,
    sets: &[String],
    cand: &Candidate,
    threads: usize,
) -> Result<(Reading, Cost)> {
    let scratch = tempfile::tempdir()?;
    // The peak of the resident set is read from `VmHWM`, which only grows: reset it so each
    // reading reports its own peak (a failed write leaves the peak so far).
    let _ = std::fs::write("/proc/self/clear_refs", "5");
    let started = std::time::Instant::now();
    let (cpu0, _) = process_usage();
    let clock = || started.elapsed().as_secs_f64();
    let r = sc_kernel::run_at(threads, || {
        read_many(
            &sc_app::harness_host(),
            ckpt,
            scratch.path(),
            sets,
            std::slice::from_ref(cand),
            &clock,
        )
    })
    .map_err(|d| anyhow::anyhow!("{}: {}", d.code().as_str(), d.message))?
    .map_err(|d| anyhow::anyhow!("{}: {}", d.code().as_str(), d.message))?;
    let (cpu1, rss) = process_usage();
    let reading = r.into_iter().next().context("no reading")?;
    if reading.nets.is_empty() {
        bail!("the timer read no data net");
    }
    Ok((
        reading,
        Cost {
            wall_s: started.elapsed().as_secs_f64(),
            cpu_s: cpu1 - cpu0,
            peak_rss_mib: rss,
        },
    ))
}

/// The error of a class of pins by bin: the median ratio, the raw error and the error after the
/// design's median ratio is divided out, per bin.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub(crate) struct ClassStat {
    pub samples: usize,
    pub ratio_median: Option<f64>,
    pub raw_error_p95: Option<f64>,
    pub norm_error_p95: Option<f64>,
}

/// One candidate on one design.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub(crate) struct CandidateRecord {
    pub rho_endpoints: Option<f64>,
    pub rho_near_critical: Option<f64>,
    pub rho_pins: Option<f64>,
    pub critical_overlap: Option<f64>,
    pub violator_precision: Option<f64>,
    pub violator_recall: Option<f64>,
    pub ratio_median: Option<f64>,
    pub raw_error_p95: Option<f64>,
    pub raw_error_worst: Option<f64>,
    pub norm_error_p95: Option<f64>,
    pub samples: usize,
    pub endpoints: usize,
    pub near_critical_pins: usize,
    pub by_depth: BTreeMap<String, ClassStat>,
    pub by_fanout: BTreeMap<String, ClassStat>,
    /// The twelve driver cell families with the most samples, by family name.
    pub by_family: BTreeMap<String, ClassStat>,
    pub cost: Cost,
    /// The error at the role nets of the arithmetic regions, with its own quantiles.
    #[serde(default)]
    pub role: Option<RoleStat>,
}

/// Names of what only one side has, with the count and the first names.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub(crate) struct Unmatched {
    pub count: usize,
    pub first: Vec<String>,
}

/// One design.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub(crate) struct DesignRecord {
    pub design: String,
    pub target_ps: u64,
    /// The step whose checkpoint is the reference.
    pub reference_step: String,
    pub matched_drivers: usize,
    pub matched_sinks: usize,
    pub swapped_sinks: Unmatched,
    pub only_pred_sinks: Unmatched,
    pub only_ref_sinks: Unmatched,
    pub only_pred_drivers: Unmatched,
    pub only_ref_drivers: Unmatched,
    pub only_endpoints: Unmatched,
    /// The worst endpoint slack of the reference in ps, and the cost of reading it.
    pub reference_wns_ps: Option<f64>,
    pub reference_cost: Cost,
    /// By model id `<cell>.<wire>.<buffer>`.
    pub candidates: BTreeMap<String, CandidateRecord>,
    /// The models that failed, with the reason.
    pub failed: BTreeMap<String, String>,
    /// The drift of the required time of the sinks between the checkpoints of `uniquify` and
    /// `remap`, by model id (the models that read no wire).
    pub drift: BTreeMap<String, DriftRecord>,
    /// The same models against the first placed netlist, before the setup repair.
    #[serde(default)]
    pub pre_repair: Option<Box<DesignRecord>>,
    /// The models without a placement read on the last placed netlist itself, against the placed
    /// timer on the same netlist: the error of the timer alone, with no change of the netlist
    /// between the two readings and every pin paired by its own name.
    #[serde(default)]
    pub same_netlist: Option<Box<DesignRecord>>,
}

/// The shifts of a group of pins, in ps.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub(crate) struct ShiftStat {
    pub n: usize,
    pub median_ps: Option<f64>,
    pub p95_abs_ps: Option<f64>,
    pub worst_abs_ps: Option<f64>,
}

impl ShiftStat {
    fn of(v: &[f64]) -> ShiftStat {
        let (n, median_ps, p95_abs_ps, worst_abs_ps) = shift_summary(v);
        ShiftStat {
            n,
            median_ps,
            p95_abs_ps,
            worst_abs_ps,
        }
    }
}

/// The change of the required time of the sink pins that the checkpoints of `uniquify` and
/// `remap` share: every pin, the pins with nothing changed downstream, and the pins that read
/// nothing that changed (the control: their shift must be 0).
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub(crate) struct DriftRecord {
    pub all: ShiftStat,
    pub downstream_unchanged: ShiftStat,
    pub nothing_changed: ShiftStat,
}

/// The record of a run (`--record`).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub(crate) struct Record {
    pub schema_version: u32,
    /// `<stamp>-<target>`.
    pub id: String,
    pub target_id: String,
    pub siliconcraft_commit: String,
    pub siliconcraft_dirty: bool,
    pub designs: Vec<DesignRecord>,
    /// The error at the role nets of all the designs together, by model id.
    #[serde(default)]
    pub role_pooled: BTreeMap<String, PooledRole>,
}

/// The error of one model at the role nets of every design of a run, pooled, with the form and
/// quantile the data decide on (`role_error::decide`).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub(crate) struct PooledRole {
    /// The step whose checkpoint is the reference.
    pub reference_step: String,
    /// The error of all the samples together; its quantiles are the candidate tolerances.
    pub all: RoleStat,
    /// Each design under the tolerances of `all`: the nets it has called failing and how many
    /// of those are met in the reference.
    pub per_design: BTreeMap<String, RoleStat>,
    /// `abs` or `rel`.
    pub form: String,
    /// The least quantile of the grid with no wrong call in any design, `None` when there is none.
    pub quantile: Option<String>,
    /// The nets of each design above the tolerance (`max`) of the other designs together, in
    /// total, by form: how the form carries over to a design it was not measured on.
    pub held_out_abs: u64,
    pub held_out_rel: u64,
}

/// The model whose error is `datapath.timer_error`: the step model of the stage `datapath` (the
/// delay of each arc at its gain, an ideal buffer tree, no wire).
pub(crate) const FIRST_TIMER: &str = "gain_line.none.ideal_tree";

/// The value of the knob `datapath.timer_error` that a record gives, in ps: the quantile the data
/// decide on of the absolute slack error of the first timer. `None` when the decision is the
/// relative form (the knob is in ps) or no quantile is clean.
pub(crate) fn measured_timer_error(rec: &Record) -> Option<f64> {
    let p = rec.role_pooled.get(FIRST_TIMER)?;
    let q = p.quantile.as_deref()?;
    (p.form == "abs")
        .then(|| p.all.slack_pess_ps.get(q).map(|v| v.max(0.0)))
        .flatten()
}

/// The line that says whether the kit value of `bench/reference/synth.toml` is the measured one.
pub(crate) fn timer_error_line(root: &Path, rec: &Record) -> String {
    let measured = measured_timer_error(rec);
    let kit = std::fs::read_to_string(root.join("bench/reference/synth.toml"))
        .map_err(anyhow::Error::from)
        .and_then(|t| crate::pulp::kit::datapath_timer_error_ps(&t, crate::pulp::kit::Kit::SKY130));
    match (kit, measured) {
        (Ok(k), Some(m)) if (k - m).abs() <= 0.5 => {
            format!("datapath.timer_error: the kit value {k} ps is the measured {m:.1} ps")
        }
        (Ok(k), Some(m)) => format!(
            "datapath.timer_error: the kit value {k} ps is not the measured {m:.1} ps (set `datapath_timer_error_ps` of `library.sky130_hd` in bench/reference/synth.toml)"
        ),
        (Ok(k), None) => format!(
            "datapath.timer_error: the kit value {k} ps; this run gives no absolute value (relative form or no clean quantile)"
        ),
        (Err(e), Some(m)) => {
            format!("datapath.timer_error: no kit value ({e}); this run measured {m:.1} ps")
        }
        (Err(e), None) => format!("datapath.timer_error: no kit value ({e}) and no measured one"),
    }
}

/// The role-net samples of each design, by model id, with the reference step of the pool.
type RolePools = BTreeMap<String, (String, Vec<(String, Vec<Sample>)>)>;

/// The pooled record of every model from the samples of every design.
fn pooled(pools: &RolePools) -> BTreeMap<String, PooledRole> {
    let mut out = BTreeMap::new();
    for (id, (reference_step, per)) in pools {
        let all_samples: Vec<Sample> = per.iter().flat_map(|(_, s)| s.iter().cloned()).collect();
        if all_samples.is_empty() {
            continue;
        }
        let all = role_stat(&all_samples);
        // The points (`<design>@<ps>`) of one design are one design for the decision.
        let mut by_design: BTreeMap<String, Vec<Sample>> = BTreeMap::new();
        for (point, s) in per {
            let name = point.split_once('@').map_or(point.as_str(), |(d, _)| d);
            by_design
                .entry(name.to_owned())
                .or_default()
                .extend(s.iter().cloned());
        }
        let samples_of: Vec<Vec<Sample>> = by_design.values().cloned().collect();
        let under: Vec<RoleStat> = per
            .iter()
            .map(|(_, s)| role_error::role_stat_under(s, &all))
            .collect();
        let d = role_error::decide(&samples_of, &all);
        out.insert(
            id.clone(),
            PooledRole {
                reference_step: reference_step.clone(),
                all,
                per_design: per.iter().map(|(n, _)| n.clone()).zip(under).collect(),
                form: d.form.to_owned(),
                quantile: d.quantile.map(str::to_owned),
                held_out_abs: d.held_out_abs,
                held_out_rel: d.held_out_rel,
            },
        );
    }
    out
}

/// Checks a record file `<target>/<stamp>-<target>.json` of the suite folder.
///
/// # Errors
/// A file that is not a record, has another schema version or whose name differs from its id.
pub(crate) fn validate(rel: &Path, text: &str) -> Result<Record> {
    let r: Record = serde_json::from_str(text).context("not a timing-predict record")?;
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
        bail!("the id `{}` does not end in -{}", r.id, r.target_id);
    }
    Ok(r)
}

fn unmatched(c: &super::predict_match::Class) -> Unmatched {
    Unmatched {
        count: c.count,
        first: c.first.clone(),
    }
}

fn class_stat(m: &Measures) -> ClassStat {
    ClassStat {
        samples: m.samples,
        ratio_median: m.ratio_median,
        raw_error_p95: m.raw_error_p95,
        norm_error_p95: m.norm_error_p95,
    }
}

fn class_stats(rows: Vec<(&'static str, Measures)>) -> BTreeMap<String, ClassStat> {
    rows.into_iter()
        .map(|(k, m)| (k.to_owned(), class_stat(&m)))
        .collect()
}

/// The record of one candidate from its matching.
pub(crate) fn candidate_record(m: &Matching, cost: Cost, roles: &[RoleNet]) -> CandidateRecord {
    let s = measures(m);
    CandidateRecord {
        rho_endpoints: s.rho_endpoints,
        rho_near_critical: s.rho_near,
        rho_pins: s.rho_pins,
        critical_overlap: s.critical_overlap,
        violator_precision: s.violator_precision,
        violator_recall: s.violator_recall,
        ratio_median: s.ratio_median,
        raw_error_p95: s.raw_error_p95,
        raw_error_worst: s.raw_error_worst,
        norm_error_p95: s.norm_error_p95,
        samples: s.samples,
        endpoints: s.endpoints,
        near_critical_pins: s.near_pins,
        by_depth: class_stats(by_class(m, Axis::Depth)),
        by_fanout: class_stats(by_class(m, Axis::Fanout)),
        by_family: by_family(m, 12)
            .into_iter()
            .map(|(k, v)| (k, class_stat(&v)))
            .collect(),
        cost,
        role: (!roles.is_empty())
            .then(|| role_stat(&samples(m, roles)))
            .filter(|r| r.n > 0),
    }
}

/// `rows.jsonl`: one line per matched pin and edge, in matching order.
fn write_rows(path: &Path, m: &Matching) -> Result<()> {
    let mut s = String::new();
    for p in &m.pairs {
        for (e, edge) in ["rise", "fall"].iter().enumerate() {
            writeln!(
                s,
                "{}",
                serde_json::json!({
                    "pred": p.pred.name, "ref": p.refr.name, "driver": p.driver, "edge": edge,
                    "pred_arrival_ps": p.pred.arrival[e], "ref_arrival_ps": p.refr.arrival[e],
                    "pred_slack_ps": p.pred.slack, "ref_slack_ps": p.refr.slack,
                    "depth": p.depth, "fanout": p.fanout, "cell": p.cell, "swapped": p.swapped,
                })
            )?;
        }
    }
    std::fs::write(path, s).with_context(|| format!("cannot write {}", path.display()))
}

/// The role-net error of one model as a short table.
pub(crate) fn render_role(title: &str, r: &RoleStat) -> String {
    let mut s = String::new();
    let _ = writeln!(
        s,
        "{title}: {} nets ({} operand, {} result), worst predicted slack {} ps, median slack error {} ps, rank correlation of |error| with arrival {}",
        r.n,
        r.n_operand,
        r.n_result,
        opt(r.pred_worst_slack_ps, 1),
        opt(r.slack_bias_ps, 1),
        opt(r.err_vs_arrival_spearman, 2)
    );
    let _ = writeln!(
        s,
        "    {:<22} {}",
        "quantile",
        role_error::GRID.map(|(k, _)| format!("{k:>8}")).join(" ")
    );
    for (name, m, digits) in [
        ("slack |err| ps", &r.slack_abs_ps, 1),
        ("slack |err| / arr", &r.slack_rel, 3),
        ("slack pessimism ps", &r.slack_pess_ps, 1),
        ("slack pessim. / arr", &r.slack_pess_rel, 3),
        ("arrival |err| ps", &r.arrival_abs_ps, 1),
        ("arrival |err| / arr", &r.arrival_rel, 3),
    ] {
        let cells: Vec<String> = role_error::GRID
            .iter()
            .map(|(k, _)| format!("{:>8}", opt(m.get(*k).copied(), digits)))
            .collect();
        let _ = writeln!(s, "    {name:<22} {}", cells.join(" "));
    }
    for form in ["abs", "rel"] {
        let cells: Vec<String> = role_error::GRID
            .iter()
            .map(|(k, _)| {
                format!(
                    "{:>8}",
                    r.exceptions
                        .get(&format!("{form}.{k}"))
                        .copied()
                        .unwrap_or(0)
                )
            })
            .collect();
        let _ = writeln!(
            s,
            "    {:<22} {}",
            format!("exceptions, {form}"),
            cells.join(" ")
        );
        let cells: Vec<String> = role_error::GRID
            .iter()
            .map(|(k, _)| {
                let c = r
                    .called
                    .get(&format!("{form}.{k}"))
                    .copied()
                    .unwrap_or_default();
                format!("{:>8}", format!("{}/{}", c.wrong, c.surely))
            })
            .collect();
        let _ = writeln!(
            s,
            "    {:<22} {}",
            format!("wrong/called, {form}"),
            cells.join(" ")
        );
    }
    s
}

fn opt(x: Option<f64>, digits: usize) -> String {
    x.map_or_else(|| "-".to_owned(), |v| format!("{v:.digits$}"))
}

/// The table of one design.
#[allow(clippy::too_many_lines, reason = "one table in print order")]
pub(crate) fn render(d: &DesignRecord) -> String {
    let mut s = String::new();
    let _ = writeln!(
        s,
        "{} at {} ps, reference = checkpoint of `{}` (wns {} ps, {:.0} s)",
        d.design,
        d.target_ps,
        d.reference_step,
        opt(d.reference_wns_ps, 0),
        d.reference_cost.wall_s
    );
    let _ = writeln!(
        s,
        "  matched: {} drivers, {} sinks ({} swapped); prediction only: {} sinks, {} drivers; \
         reference only: {} sinks, {} drivers; endpoints in one side only: {}",
        d.matched_drivers,
        d.matched_sinks,
        d.swapped_sinks.count,
        d.only_pred_sinks.count,
        d.only_pred_drivers.count,
        d.only_ref_sinks.count,
        d.only_ref_drivers.count,
        d.only_endpoints.count
    );
    for (what, u) in [
        ("prediction-only sinks", &d.only_pred_sinks),
        ("reference-only sinks", &d.only_ref_sinks),
        ("prediction-only drivers", &d.only_pred_drivers),
        ("reference-only drivers", &d.only_ref_drivers),
        ("swapped sinks", &d.swapped_sinks),
        ("endpoints in one side only", &d.only_endpoints),
    ] {
        if u.count > 0 {
            let _ = writeln!(s, "    {what}: {} (first: {})", u.count, u.first.join(", "));
        }
    }
    let _ = writeln!(
        s,
        "  {:<34} {:>7} {:>7} {:>6} {:>6} {:>6} {:>7} {:>7} {:>7} {:>8} {:>6} {:>6}",
        "model",
        "rho_ep",
        "rho_nc",
        "crit",
        "v_prec",
        "v_rec",
        "ratio",
        "raw95",
        "norm95",
        "samples",
        "cpu_s",
        "MiB"
    );
    for (id, c) in &d.candidates {
        let _ = writeln!(
            s,
            "  {:<34} {:>7} {:>7} {:>6} {:>6} {:>6} {:>7} {:>7} {:>7} {:>8} {:>6.1} {:>6.0}",
            id,
            opt(c.rho_endpoints, 3),
            opt(c.rho_near_critical, 3),
            opt(c.critical_overlap, 2),
            opt(c.violator_precision, 2),
            opt(c.violator_recall, 2),
            opt(c.ratio_median, 3),
            opt(c.raw_error_p95, 3),
            opt(c.norm_error_p95, 3),
            c.samples,
            c.cost.cpu_s,
            c.cost.peak_rss_mib
        );
    }
    for (id, why) in &d.failed {
        let _ = writeln!(s, "  {id:<34} FAILED: {why}");
    }
    for (id, c) in &d.candidates {
        if let Some(r) = &c.role {
            s.push_str(&render_role(&format!("  role nets, {id}"), r));
        }
    }
    for (id, r) in &d.drift {
        let _ = writeln!(
            s,
            "  required-time drift uniquify to remap, {id}: median / p95 / worst |shift| in ps (pins)"
        );
        for (what, g) in [
            ("all shared sinks", &r.all),
            ("nothing downstream changed", &r.downstream_unchanged),
            ("nothing the pin reads changed", &r.nothing_changed),
        ] {
            let _ = writeln!(
                s,
                "    {what:<30} {} / {} / {} ({})",
                opt(g.median_ps, 1),
                opt(g.p95_abs_ps, 1),
                opt(g.worst_abs_ps, 1),
                g.n
            );
        }
    }
    for (title, pick) in [("depth", true), ("fanout", false)] {
        let _ = writeln!(s, "  error after the median ratio (p95) by {title}:");
        for (id, c) in &d.candidates {
            let m = if pick { &c.by_depth } else { &c.by_fanout };
            let cells: Vec<String> = m
                .iter()
                .map(|(k, v)| format!("{k}: {} (n {})", opt(v.norm_error_p95, 2), v.samples))
                .collect();
            let _ = writeln!(s, "    {id:<32} {}", cells.join("; "));
        }
    }
    if let Some(p) = &d.pre_repair {
        let _ = writeln!(
            s,
            "  against the first placed netlist, before the setup repair:"
        );
        s.push_str(&render(p));
    }
    if let Some(p) = &d.same_netlist {
        let _ = writeln!(
            s,
            "  the models read on the last placed netlist itself, against the placed timer on it:"
        );
        s.push_str(&render(p));
    }
    s
}

/// Every number of a record as a metric key `timing_predict.<design, dots as _>.<cell>.<wire>.<buffer>.
/// <class>.<measure>` and its value, in key order; the class is `all`, `depth_<bin>` or
/// `fanout_<bin>`.
pub(crate) fn keys(r: &Record) -> Vec<(String, f64)> {
    let mut out = Vec::new();
    let mut flat: Vec<(String, &DesignRecord)> = Vec::new();
    for d in &r.designs {
        flat.push((d.design.replace('.', "_"), d));
        if let Some(p) = &d.pre_repair {
            flat.push((format!("{}_pre_repair", d.design.replace('.', "_")), p));
        }
        if let Some(p) = &d.same_netlist {
            flat.push((format!("{}_same_netlist", d.design.replace('.', "_")), p));
        }
    }
    for (name, d) in flat {
        for (id, c) in &d.candidates {
            let base = format!("timing_predict.{name}.{id}");
            let mut put = |class: &str, measure: &str, v: Option<f64>| {
                if let Some(v) = v.filter(|v| v.is_finite()) {
                    out.push((format!("{base}.{class}.{measure}"), v));
                }
            };
            put("all", "rho_endpoints", c.rho_endpoints);
            put("all", "rho_near_critical", c.rho_near_critical);
            put("all", "rho_pins", c.rho_pins);
            put("all", "critical_overlap", c.critical_overlap);
            put("all", "violator_precision", c.violator_precision);
            put("all", "violator_recall", c.violator_recall);
            put("all", "ratio_median", c.ratio_median);
            put("all", "raw_error_p95", c.raw_error_p95);
            put("all", "norm_error_p95", c.norm_error_p95);
            put("all", "cpu_s", Some(c.cost.cpu_s));
            put("all", "wall_s", Some(c.cost.wall_s));
            put("all", "peak_rss_mib", Some(c.cost.peak_rss_mib));
            if let Some(r) = &c.role {
                for (k, v) in role_error::keys(r) {
                    put("role", &k, Some(v));
                }
            }
            for (kind, m) in [
                ("depth", &c.by_depth),
                ("fanout", &c.by_fanout),
                ("family", &c.by_family),
            ] {
                for (bin, v) in m {
                    put(&format!("{kind}_{bin}"), "ratio_median", v.ratio_median);
                    put(&format!("{kind}_{bin}"), "norm_error_p95", v.norm_error_p95);
                }
            }
        }
        for (id, r) in &d.drift {
            let base = format!("timing_predict.{name}.{id}");
            for (class, g) in [
                ("drift_all", &r.all),
                ("drift_downstream_unchanged", &r.downstream_unchanged),
                ("drift_nothing_changed", &r.nothing_changed),
            ] {
                for (measure, v) in [
                    ("median_ps", g.median_ps),
                    ("p95_abs_ps", g.p95_abs_ps),
                    ("worst_abs_ps", g.worst_abs_ps),
                ] {
                    if let Some(v) = v.filter(|v| v.is_finite()) {
                        out.push((format!("{base}.{class}.{measure}"), v));
                    }
                }
            }
        }
    }
    for (id, p) in &r.role_pooled {
        let base = format!("timing_predict.pooled.{id}");
        for (k, v) in role_error::keys(&p.all) {
            out.push((format!("{base}.role.{k}"), v));
        }
        for (design, st) in &p.per_design {
            for (k, v) in role_error::keys(st).into_iter().filter(|(k, _)| {
                k.starts_with("surely.") || k.starts_with("wrong.") || k.starts_with("exceptions.")
            }) {
                out.push((
                    format!(
                        "timing_predict.{}.{id}.role_pooled.{k}",
                        design.replace('.', "_")
                    ),
                    v,
                ));
            }
        }
        #[allow(clippy::cast_precision_loss, reason = "counts of role nets")]
        for (k, v) in [
            ("held_out_abs", p.held_out_abs),
            ("held_out_rel", p.held_out_rel),
        ] {
            out.push((format!("{base}.role.{k}"), v as f64));
        }
    }
    out
}

/// The record of every model of `preds` against the reference `refr`; the rows of each model go
/// to `<rows>-<model>.jsonl`.
fn score(
    (design, ps): (&str, u64),
    reference_step: &str,
    (refr, ref_cost): (&Reading, Cost),
    preds: &BTreeMap<String, (Reading, Cost)>,
    rows: &Path,
) -> Result<(DesignRecord, BTreeMap<String, Vec<Sample>>)> {
    let mut pool: BTreeMap<String, Vec<Sample>> = BTreeMap::new();
    let mut rec = DesignRecord {
        design: design.to_owned(),
        target_ps: ps,
        reference_step: reference_step.to_owned(),
        matched_drivers: 0,
        matched_sinks: 0,
        swapped_sinks: Unmatched::default(),
        only_pred_sinks: Unmatched::default(),
        only_ref_sinks: Unmatched::default(),
        only_pred_drivers: Unmatched::default(),
        only_ref_drivers: Unmatched::default(),
        only_endpoints: Unmatched::default(),
        reference_wns_ps: refr
            .endpoints
            .iter()
            .map(|(_, s)| *s)
            .filter(|s| s.is_finite())
            .min_by(f64::total_cmp),
        reference_cost: ref_cost,
        candidates: BTreeMap::new(),
        failed: BTreeMap::new(),
        drift: BTreeMap::new(),
        pre_repair: None,
        same_netlist: None,
    };
    for (id, (pred, cost)) in preds {
        let matching = match_sides(pred, refr);
        let name = rows.with_file_name(format!(
            "{}-{id}.jsonl",
            rows.file_name().and_then(|n| n.to_str()).unwrap_or("rows")
        ));
        write_rows(&name, &matching)?;
        {
            let mut role_rows = String::new();
            for v in role_error::diagnose(&matching, pred, refr) {
                let _ = writeln!(role_rows, "{v}");
            }
            let rn = name.with_file_name(
                name.file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("rows")
                    .replace("rows", "rows-role"),
            );
            std::fs::write(&rn, role_rows)
                .with_context(|| format!("cannot write {}", rn.display()))?;
        }
        rec.matched_drivers = matching.pairs.iter().filter(|p| p.driver).count();
        if rec.matched_drivers == 0 {
            bail!("{design}: no driver pin of the two netlists has the same name");
        }
        rec.matched_sinks = matching.pairs.iter().filter(|p| !p.driver).count();
        rec.swapped_sinks = unmatched(&matching.swapped);
        rec.only_pred_sinks = unmatched(&matching.only_pred_sinks);
        rec.only_ref_sinks = unmatched(&matching.only_ref_sinks);
        rec.only_pred_drivers = unmatched(&matching.only_pred_drivers);
        rec.only_ref_drivers = unmatched(&matching.only_ref_drivers);
        rec.only_endpoints = unmatched(&matching.only_endpoints);
        pool.insert(id.clone(), samples(&matching, &pred.roles));
        rec.candidates
            .insert(id.clone(), candidate_record(&matching, *cost, &pred.roles));
    }
    Ok((rec, pool))
}

/// Runs the bench.
///
/// # Errors
/// A run that is missing and cannot be started, a checkpoint that does not load, a reference
/// that cannot be timed.
#[allow(
    clippy::too_many_lines,
    reason = "one run of the bench in order: the runs, the reference, each model, the record"
)]
pub(crate) fn run(root: &Path, mode: &Mode) -> Result<()> {
    let wanted = |d: &str, ps: u64, x: &str| x == d || x == format!("{d}@{ps}");
    let designs: Vec<(&str, u64)> = if mode.designs.is_empty() {
        DESIGNS.to_vec()
    } else {
        every_design()
            .filter(|(d, ps)| mode.designs.iter().any(|x| wanted(d, *ps, x)))
            .collect()
    };
    let names = || {
        every_design()
            .map(|(d, ps)| format!("{d}@{ps}"))
            .collect::<Vec<_>>()
            .join(", ")
    };
    if let Some(x) = mode
        .designs
        .iter()
        .find(|x| !every_design().any(|(d, ps)| wanted(d, ps, x)))
    {
        bail!("{x} is not a design of this bench: {}", names());
    }
    if designs.is_empty() {
        bail!("no such design; the designs are {}", names());
    }
    let work = root.join(WORK_DIR);
    let mut records = Vec::new();
    let mut role_pools: RolePools = BTreeMap::new();
    for (design, ps) in designs {
        let logs = match &mode.sweep {
            Some(s) => s.clone(),
            None => start_run(root, design, ps, mode.threads)?,
        };
        let run = find_run(&logs, design, ps)?;
        println!(
            "{design}: prediction {}, reference {} ({})",
            run.pred.display(),
            run.reference.display(),
            run.reference_step
        );
        let (refr, ref_cost) = read_one(
            &run.reference,
            &run.sets,
            &reference_candidate(),
            mode.threads,
        )
        .with_context(|| format!("{design}: the reference"))?;
        let dir = work.join(format!("{design}@{ps}"));
        std::fs::create_dir_all(&dir)?;
        let mut preds: BTreeMap<String, (Reading, Cost)> = BTreeMap::new();
        let mut failed: BTreeMap<String, String> = BTreeMap::new();
        for m in &MODELS {
            let id = m.id();
            match read_one(&run.pred, &run.sets, &m.candidate(), mode.threads) {
                Ok(x) => {
                    preds.insert(id, x);
                }
                Err(e) => {
                    println!("{design}: {id} failed: {e:#}");
                    failed.insert(id, format!("{e:#}"));
                }
            }
        }
        let (mut rec, pool_final) = score(
            (design, ps),
            &run.reference_step,
            (&refr, ref_cost),
            &preds,
            &dir.join("rows"),
        )?;
        rec.failed.clone_from(&failed);
        let failed_same_dummy: BTreeMap<String, String> = BTreeMap::new();
        let mut pool_for_role: Option<BTreeMap<String, Vec<Sample>>> = None;
        if let Some(placed) = &run.placed {
            // The second reference: the first placed netlist, before the setup repair.
            let (pre, pre_cost) = read_one(placed, &run.sets, &reference_candidate(), mode.threads)
                .with_context(|| format!("{design}: the pre-repair reference"))?;
            let (mut sub, pool_pre) = score(
                (design, ps),
                PLACED_STEP,
                (&pre, pre_cost),
                &preds,
                &dir.join("rows-pre"),
            )?;
            sub.failed = failed;
            rec.pre_repair = Some(Box::new(sub));
            pool_for_role = Some(pool_pre);
        }
        // The error of the timer alone: the models that need no placement read on the last
        // placed netlist itself, against the placed timer on the same netlist. Nothing changed
        // between the two readings, so every pin has its own name on both sides.
        let mut preds_same: BTreeMap<String, (Reading, Cost)> = BTreeMap::new();
        for m in MODELS.iter().filter(|m| m.placement == Placement::None) {
            let id = m.id();
            match read_one(&run.reference, &run.sets, &m.candidate(), mode.threads) {
                Ok(x) => {
                    preds_same.insert(id, x);
                }
                Err(e) => println!("{design}: {id} failed on the last netlist: {e:#}"),
            }
        }
        let (mut same, pool_same) = score(
            (design, ps),
            &run.reference_step,
            (&refr, ref_cost),
            &preds_same,
            &dir.join("rows-same"),
        )?;
        same.failed.clone_from(&failed_same_dummy);
        rec.same_netlist = Some(Box::new(same));
        if let Some(uniq) = &run.uniquify {
            // The drift of the required time, with the models that need no placement.
            for m in MODELS.iter().filter(|m| m.placement == Placement::None) {
                let id = m.id();
                let Some((after, _)) = preds.get(&id) else {
                    continue;
                };
                match read_one(uniq, &run.sets, &m.candidate(), mode.threads) {
                    Ok((before, _)) => {
                        let d = drift(&before, after);
                        rec.drift.insert(
                            id,
                            DriftRecord {
                                all: ShiftStat::of(&d.all),
                                downstream_unchanged: ShiftStat::of(&d.downstream_unchanged),
                                nothing_changed: ShiftStat::of(&d.nothing_changed),
                            },
                        );
                    }
                    Err(e) => {
                        rec.failed.insert(format!("{id}.drift"), format!("{e:#}"));
                    }
                }
            }
        }
        // The role nets are scored on the last placed netlist of the run (sized and buffered by
        // the setup repair): the model and the placed timer read the same netlist, so what is
        // left is the error of the timer. The reading of the model on the netlist of `remap` is
        // in the record too (`candidates`): it also holds what the later steps changed, sizing
        // and buffering of the paths upstream of a net, which is no error of the timer.
        drop((pool_for_role, pool_final));
        for (id, s) in pool_same {
            role_pools
                .entry(id)
                .or_insert_with(|| (run.reference_step.clone(), Vec::new()))
                .1
                .push((format!("{design}@{ps}"), s));
        }
        print!("{}", render(&rec));
        records.push(rec);
    }
    {
        let pooled = pooled(&role_pools);
        for (id, p) in &pooled {
            println!(
                "role nets, all designs, {id} against {}: form {}, quantile {}, held-out exceptions abs {} rel {}",
                p.reference_step,
                p.form,
                p.quantile.as_deref().unwrap_or("none"),
                p.held_out_abs,
                p.held_out_rel
            );
            print!("{}", render_role("  pooled", &p.all));
            for (design, st) in &p.per_design {
                print!(
                    "{}",
                    render_role(&format!("  {design} under the pooled tolerances"), st)
                );
            }
        }
        let probe = Record {
            schema_version: SCHEMA_VERSION,
            id: String::new(),
            target_id: TARGET.to_owned(),
            siliconcraft_commit: String::new(),
            siliconcraft_dirty: false,
            role_pooled: pooled,
            designs: Vec::new(),
        };
        println!("{}", timer_error_line(root, &probe));
    }
    if mode.record {
        crate::benchmarks::require_recordable(root)?;
        let git = |args: &[&str]| -> String {
            std::process::Command::new("git")
                .arg("-C")
                .arg(root)
                .args(args)
                .output()
                .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
                .unwrap_or_default()
        };
        let (commit, dirty) = crate::pulp::pnr::source_state(git);
        #[allow(
            clippy::disallowed_methods,
            reason = "the stamp names when the record was made"
        )]
        let secs = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        let id = format!("{}-{TARGET}", crate::pulp::results::utc_stamp(secs));
        let rec = Record {
            schema_version: SCHEMA_VERSION,
            id: id.clone(),
            target_id: TARGET.to_owned(),
            siliconcraft_commit: commit,
            siliconcraft_dirty: dirty,
            role_pooled: pooled(&role_pools),
            designs: records,
        };
        // Every number of the record is a metric of `bench/metrics.toml`.
        let reg = crate::bench_metrics::Registry::load(root)?;
        let missing: Vec<String> = keys(&rec)
            .into_iter()
            .map(|(k, _)| k)
            .filter(|k| reg.lookup(k).is_none())
            .collect();
        if !missing.is_empty() {
            bail!(
                "no entry in bench/metrics.toml for {} keys of the record, first {}",
                missing.len(),
                missing[0]
            );
        }
        let path = crate::pulp::results::write_new(
            &root.join("bench/results").join(SUITE),
            TARGET,
            &id,
            &(serde_json::to_string_pretty(&rec)? + "\n"),
        )?;
        println!("recorded {}", path.display());
    }
    Ok(())
}

/// Starts the graded run of `design` at `ps` through the harness of `bench corpus pnr
/// --front-at`, keeping the checkpoints of [`KEEP`]. One run per design, one
/// `bench corpus pnr` at a time.
fn start_run(root: &Path, design: &str, ps: u64, threads: usize) -> Result<PathBuf> {
    use crate::pulp::pnr::{Flow, FrontMode, Margin, Options};
    let kit = crate::pulp::kit::Kit::SKY130;
    crate::pulp::pnr::run(
        root,
        &Options {
            to: std::collections::BTreeMap::new(),
            after_row: None,
            snapshots: None,
            resume: false,
            variants: vec![design.to_owned()],
            max_cells: u64::MAX,
            max_size: "no limit".to_owned(),
            cpu_limit_s: None,
            mem_cap_mib: None,
            jobs: 1,
            dry: true,
            record: false,
            kit,
            threads: u32::try_from(threads).unwrap_or(u32::MAX),
            compare: false,
            extra_sets: Vec::new(),
            period_ps: None,
            stop_after: None,
            from: None,
            orfs_no_repair: false,
            from_dir: None,
            front: FrontMode::FrontAt,
            front_at: vec![ps],
            arm: crate::pulp::pnr::Arm::default(),
            margin: Margin::Meet,
            flow: Flow::Ours,
            keep_steps: KEEP.iter().map(|s| (*s).to_owned()).collect(),
            equiv: None,
            logs: None,
            macro_def: None,
            macro_placer: None,
            timing_steps: crate::pulp::pnr::TIMING_STEPS
                .iter()
                .map(|s| (*s).to_owned())
                .collect(),
            buffer_order: crate::pulp::pnr::resolve_order(None, Flow::Ours, kit, false),
            buffer_order_given: false,
            rtl_trace: None,
            summary: None,
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tree(base: &Path, steps: &[&str]) {
        for s in steps {
            let d = base.join(format!("t4/run-{s}/checkpoints"));
            std::fs::create_dir_all(&d).unwrap();
            std::fs::write(d.join(format!("{s}.sckpt")), b"x").unwrap();
        }
        std::fs::write(
            base.join("sets.txt"),
            "--set\nwire.signal_c_ff_per_um=0.172\n--set\nrun.threads=4\n",
        )
        .unwrap();
    }

    #[test]
    fn find_run_takes_the_prediction_step_and_the_last_other_step() {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path().join("ibex.minimal/front-at-8000");
        tree(&base, &["uniquify", "remap", "repair", "front_grt"]);
        let r = find_run(tmp.path(), "ibex.minimal", 8000).unwrap();
        assert!(r.pred.ends_with("run-remap/checkpoints/remap.sckpt"));
        assert_eq!(r.reference_step, "front_grt");
        assert!(
            r.placed
                .unwrap()
                .ends_with("run-repair/checkpoints/repair.sckpt")
        );
        assert!(r.uniquify.is_some());
        assert_eq!(r.sets, vec!["wire.signal_c_ff_per_um=0.172".to_owned()]);
    }

    #[test]
    fn find_run_names_the_missing_checkpoint_and_the_command_that_keeps_it() {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path().join("ibex.minimal/front-at-8000");
        tree(&base, &["front_grt"]);
        let e = find_run(tmp.path(), "ibex.minimal", 8000)
            .unwrap_err()
            .to_string();
        assert!(e.contains("--keep-steps uniquify,remap,repair"), "{e}");
        let e = find_run(tmp.path(), "nothing", 8000)
            .unwrap_err()
            .to_string();
        assert!(e.contains("no sets.txt"), "{e}");
    }

    #[test]
    fn the_models_have_one_id_each_and_the_flow_knobs() {
        let ids: Vec<String> = MODELS.iter().map(Model::id).collect();
        let mut sorted = ids.clone();
        sorted.sort();
        sorted.dedup();
        assert_eq!(sorted.len(), ids.len());
        let m = &MODELS[1];
        assert_eq!(m.id(), "gain_line.none.ideal_tree");
        assert!(
            m.candidate()
                .knobs
                .contains(&"timing.delay_calc=\"gain\"".to_owned())
        );
        // A model with a wire takes positions; one without takes none.
        for m in &MODELS {
            assert_eq!(
                m.placement == Placement::None,
                m.timing_wire == "none",
                "{}",
                m.id()
            );
        }
    }

    fn sample() -> Record {
        let c = CandidateRecord {
            rho_endpoints: Some(0.9),
            rho_near_critical: None,
            rho_pins: Some(0.8),
            critical_overlap: Some(0.5),
            violator_precision: Some(1.0),
            violator_recall: Some(0.25),
            ratio_median: Some(0.9),
            raw_error_p95: Some(0.3),
            raw_error_worst: Some(2.0),
            norm_error_p95: Some(0.2),
            samples: 10,
            endpoints: 3,
            near_critical_pins: 2,
            by_depth: BTreeMap::from([(
                "0-5".to_owned(),
                ClassStat {
                    samples: 4,
                    ratio_median: Some(1.0),
                    raw_error_p95: Some(0.1),
                    norm_error_p95: Some(0.1),
                },
            )]),
            by_fanout: BTreeMap::new(),
            by_family: BTreeMap::new(),
            cost: Cost::default(),
            role: None,
        };
        Record {
            schema_version: SCHEMA_VERSION,
            id: format!("20261125T000000Z-{TARGET}"),
            target_id: TARGET.to_owned(),
            siliconcraft_commit: "c".into(),
            siliconcraft_dirty: false,
            role_pooled: BTreeMap::new(),
            designs: vec![DesignRecord {
                design: "ibex.minimal".into(),
                target_ps: 8000,
                reference_step: "front_grt".into(),
                matched_drivers: 1,
                matched_sinks: 2,
                swapped_sinks: Unmatched::default(),
                only_pred_sinks: Unmatched::default(),
                only_ref_sinks: Unmatched::default(),
                only_pred_drivers: Unmatched::default(),
                only_ref_drivers: Unmatched::default(),
                only_endpoints: Unmatched::default(),
                reference_wns_ps: Some(-12.0),
                reference_cost: Cost::default(),
                candidates: BTreeMap::from([("nldm.none.none".to_owned(), c)]),
                failed: BTreeMap::new(),
                pre_repair: None,
                same_netlist: None,
                drift: BTreeMap::from([(
                    "nldm.none.none".to_owned(),
                    DriftRecord {
                        all: ShiftStat {
                            n: 3,
                            median_ps: Some(1.5),
                            p95_abs_ps: Some(9.0),
                            worst_abs_ps: Some(9.5),
                        },
                        ..DriftRecord::default()
                    },
                )]),
            }],
        }
    }

    #[test]
    fn a_record_is_read_back_only_under_its_own_name() {
        let r = sample();
        let text = serde_json::to_string(&r).unwrap();
        let name = format!("{TARGET}/{}.json", r.id);
        assert_eq!(validate(Path::new(&name), &text).unwrap(), r);
        let e = validate(Path::new("x/y.json"), &text)
            .unwrap_err()
            .to_string();
        assert!(e.contains("its content names"), "{e}");
    }

    #[test]
    fn every_key_of_a_record_is_in_the_metric_registry() {
        let reg =
            crate::bench_metrics::Registry::parse(include_str!("../../../bench/metrics.toml"))
                .unwrap();
        let ks = keys(&sample());
        assert!(ks.len() > 10);
        for (k, _) in ks {
            assert!(reg.lookup(&k).is_some(), "no metrics.toml entry for {k}");
        }
    }

    #[test]
    fn the_table_names_the_classes_and_the_failures() {
        let mut r = sample();
        r.designs[0].failed.insert(
            "gain_line.trial_steiner.ideal_tree".into(),
            "SYN0705: no trial".into(),
        );
        r.designs[0].only_pred_sinks = Unmatched {
            count: 2,
            first: vec!["b/A".into()],
        };
        let t = render(&r.designs[0]);
        assert!(t.contains("nldm.none.none"), "{t}");
        assert!(t.contains("FAILED: SYN0705: no trial"), "{t}");
        assert!(t.contains("prediction-only sinks: 2 (first: b/A)"), "{t}");
        assert!(t.contains("0-5: 0.10"), "{t}");
    }
}
