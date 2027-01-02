//! The recorded benchmark runs as one generated file, `docs/site/generated/benchmarks.json`.
//!
//! Every file under `bench/results/` is read with the serde types of the writers
//! (`pulp/results.rs`, `pulp/synth.rs`); a file that does not parse is an error that names the
//! file. The output is normalised: maps are sorted, runs are ordered by the UTC stamp of the
//! file name (then the target and the path), dates come from the stamp, and a field that a run
//! did not measure is absent. Whether a commit is on main is computed with `git` at generation
//! time; without `git` (or without `origin/main`) the file says so and leaves the flag out.
//!
//! The changed list of a target compares its last two runs that are clean, on main and from the
//! host of the latest run of the target.
//!
//! The flow changes of the files in `bench/flow-changes/` ([`FLOW_CHANGES`]) go into the output with the
//! commit each is found at, and every run lists the changes its commit contains (`git merge-base
//! --is-ancestor`), so a chart can mark a change and split its lines there. A change is found by
//! the subject of its commit in the history of HEAD, because a branch is cherry-picked onto main
//! and its hashes change; the optional `commit` of an entry is a cache that is used when it names
//! a commit of the history with that subject. A subject that no commit has, or that several have
//! without a `commit` that picks one, is an error, so a stale entry fails the generation instead
//! of marking nothing. Without `git` the changes are kept with `known = false`, contained by no
//! run, and `cargo xtask docs` prints a note.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};
use serde::Serialize;

use crate::bench_metrics::{Better, Limit, Metric, Registered, Registry, StepCost};
use crate::ppa_goals::Goals;
use crate::pulp::{pnr, results, synth};
use crate::result_store::{self, Loader};

/// The directory of the recorded runs, relative to the workspace root.
pub(crate) const RESULTS_ROOT: &str = "bench/results";

/// The folder of the flow changes, one TOML file per change, relative to the workspace root.
pub(crate) const FLOW_CHANGES: &str = "bench/flow-changes";

/// The stages a flow change can name: the stages of the benchmark pages
/// (`docs/site/src/lib/benchmarks.ts`, `Stage.id`).
pub(crate) const FLOW_STAGES: [&str; 5] = ["elaborate", "synth", "placement", "cts", "routing"];

/// The ref that a recorded run must be reachable from.
pub(crate) const MAIN_REF: &str = "origin/main";

/// CPU time that moves by more than this many percent is a change, when both runs started on a
/// quiet host.
pub(crate) const CPU_CHANGE_PCT: f64 = 10.0;

/// A run started on a quiet host when its one-minute load average divided by the cores is below
/// this.
pub(crate) const QUIET_LOAD_PER_CORE: f64 = 0.25;

/// A phase is a change when its wall time is above this factor times the median of the runs
/// before it ...
const PHASE_FACTOR: f64 = 1.5;
/// ... and at least this many seconds.
const PHASE_MIN_WALL_S: f64 = 1.0;
/// The runs before it that the median is taken over (the latest quiet comparable ones) ...
const PHASE_MEDIAN_RUNS: usize = 7;
/// ... and the fewest of them with the phase that give a median.
const PHASE_MIN_RUNS: usize = 2;

/// The status of a passing `verdict.json` (`RunStatus::Equivalent` of `fc-equiv`).
const EQUIV_OK: &str = "equivalent";

const MARK_DIRTY: &str = "dirty";
const MARK_OFF_MAIN: &str = "off_main";
const MARK_NOT_PROVED: &str = "not_proved_equivalent";

// ---------------------------------------------------------------------------------------
// The output

#[derive(Debug, Serialize)]
pub(crate) struct Output {
    git: GitInfo,
    thresholds: Thresholds,
    /// The changes of the flow, by day and then by place in the history; a run names them by
    /// index.
    flow_changes: Vec<FlowChange>,
    /// The registry of the metrics (`bench/metrics.toml`) in file order, without the ignored
    /// entries; a row's `metrics` are keyed by the keys of its entries, with `*` expanded. An
    /// entry `cost.*.<measure>` is listed once for every step of the rows, with its stage.
    metrics: Vec<Metric>,
    /// The goals set by the project (`bench/reference/ppa-goals.toml`); not measured results.
    /// Absent where the generator was not given the file (the unit tests of `build`).
    #[serde(skip_serializing_if = "Option::is_none")]
    ppa_goals: Option<Goals>,
    suites: BTreeMap<String, Suite>,
}

/// One file of [`FLOW_CHANGES`], as written.
#[derive(Debug, Clone, PartialEq, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct FlowChangeEntry {
    /// The name of the file the entry is in; not a field of the file.
    #[serde(skip)]
    pub file: String,
    /// The subject of the commit that made the change, as it is on main.
    pub subject: String,
    /// The full hash of that commit, a cache: used when the history has it with the subject.
    #[serde(default)]
    pub commit: Option<String>,
    /// The day of the commit, `YYYY-MM-DD`.
    pub date: String,
    /// What changed, in a short sentence.
    pub text: String,
    /// The stages whose numbers move ([`FLOW_STAGES`]).
    pub stages: Vec<String>,
}

/// One change of the flow, found in the history: after it, the rows of a stage do not compare
/// with the rows before.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub(crate) struct FlowChange {
    pub subject: String,
    /// The full hash the change was found at; the cache of the entry, or empty, when `git` was
    /// not there to find it.
    pub commit: String,
    pub date: String,
    pub text: String,
    pub stages: Vec<String>,
    /// Whether the commit was found in the history.
    pub known: bool,
}

/// Whether `s` is a full hash of 40 hex digits.
fn full_hash(s: &str) -> bool {
    s.len() == 40 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Whether `s` is a day, `YYYY-MM-DD`.
fn is_day(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 10
        && b[4] == b'-'
        && b[7] == b'-'
        && b.iter()
            .enumerate()
            .all(|(k, x)| k == 4 || k == 7 || x.is_ascii_digit())
}

/// The files of the folder [`FLOW_CHANGES`] under `root` as (name, text) in name order. A
/// subfolder or a file that cannot be read is an error.
pub(crate) fn read_flow_change_files(root: &Path) -> Result<Vec<(String, String)>> {
    let dir = root.join(FLOW_CHANGES);
    let mut names = Vec::new();
    for e in std::fs::read_dir(&dir).with_context(|| format!("cannot read {FLOW_CHANGES}"))? {
        let e = e?;
        let name = e.file_name().to_string_lossy().into_owned();
        if !e.file_type()?.is_file() {
            bail!("{FLOW_CHANGES}/{name}: not a file; the folder holds only `*.toml` files");
        }
        names.push(name);
    }
    names.sort();
    names
        .into_iter()
        .map(|n| {
            let text = std::fs::read_to_string(dir.join(&n))
                .with_context(|| format!("cannot read {FLOW_CHANGES}/{n}"))?;
            Ok((n, text))
        })
        .collect()
}

/// The changes of `files` ((name, TOML text) of [`FLOW_CHANGES`]), each checked: a name
/// `YYYY-MM-DD-<slug>.toml` whose day is the `date` of the file, a subject listed once in all
/// files, a full hash when there is a `commit`, a text, known stages with none twice. Ordered by
/// day, then by name; [`resolve_flow_changes`] orders the changes of one day by the history.
pub(crate) fn parse_flow_changes(files: &[(String, String)]) -> Result<Vec<FlowChangeEntry>> {
    let mut seen: BTreeMap<String, String> = BTreeMap::new();
    let mut out = Vec::new();
    for (name, text) in files {
        let at = format!("{FLOW_CHANGES}/{name}");
        let Some(stem) = name.strip_suffix(".toml") else {
            bail!("{at}: not a `*.toml` file; the folder holds only `*.toml` files");
        };
        if stem.len() < 12 || !stem.is_char_boundary(10) || !is_day(&stem[..10]) {
            bail!("{at}: the name is not `YYYY-MM-DD-<slug>.toml`");
        }
        let (day, slug) = stem.split_at(10);
        let slug = slug.strip_prefix('-').unwrap_or("");
        if slug.is_empty()
            || !slug
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        {
            bail!(
                "{at}: the name is not `YYYY-MM-DD-<slug>.toml` with a slug of lower case letters, digits and `-`"
            );
        }
        let mut c: FlowChangeEntry = toml::from_str(text).with_context(|| format!("bad {at}"))?;
        c.file.clone_from(name);
        if c.subject.trim().is_empty() {
            bail!("{at}: the subject is empty");
        }
        if let Some(first) = seen.insert(c.subject.clone(), name.clone()) {
            bail!(
                "{at}: subject `{}` is listed twice (also in {FLOW_CHANGES}/{first})",
                c.subject
            );
        }
        if let Some(h) = &c.commit
            && !full_hash(h)
        {
            bail!("{at}: `{h}` is not a full commit hash");
        }
        if !is_day(&c.date) {
            bail!("{at}: date `{}` is not YYYY-MM-DD", c.date);
        }
        if c.date != day {
            bail!(
                "{at}: the name has the day {day} but the date is {}",
                c.date
            );
        }
        if c.text.trim().is_empty() {
            bail!("{at}: the text is empty");
        }
        if c.stages.is_empty() {
            bail!("{at}: no stage");
        }
        let mut st = BTreeSet::new();
        for x in &c.stages {
            if !FLOW_STAGES.contains(&x.as_str()) {
                bail!("{at}: stage `{x}` is not one of {}", FLOW_STAGES.join(", "));
            }
            if !st.insert(x) {
                bail!("{at}: stage `{x}` twice");
            }
        }
        out.push(c);
    }
    out.sort_by(|a, b| (&a.date, &a.file).cmp(&(&b.date, &b.file)));
    Ok(out)
}

/// Finds each entry in `history` (hash and subject of every commit of HEAD), or keeps it unknown
/// when `history` is `None` (no `git`). The cached `commit` wins when the history has it with the
/// subject; else exactly one commit must have the subject. The result is ordered by day, then
/// (with a history) by the place of the commit in it, older first; without one the order of
/// `entries` stays.
///
/// # Errors
/// A subject that no commit of the history has, or that several have.
pub(crate) fn resolve_flow_changes(
    entries: Vec<FlowChangeEntry>,
    history: Option<&[(String, String)]>,
) -> Result<Vec<FlowChange>> {
    let mut out = Vec::new();
    for e in entries {
        let at = format!("{FLOW_CHANGES}/{}", e.file);
        let (commit, known) = match history {
            None => (e.commit.clone().unwrap_or_default(), false),
            Some(h) => {
                let cached = e
                    .commit
                    .as_ref()
                    .filter(|c| h.iter().any(|(x, s)| x == *c && *s == e.subject));
                if let Some(c) = cached {
                    (c.clone(), true)
                } else {
                    let found: Vec<&String> = h
                        .iter()
                        .filter(|(_, s)| *s == e.subject)
                        .map(|(x, _)| x)
                        .collect();
                    match found.as_slice() {
                        [one] => ((*one).clone(), true),
                        [] => bail!(
                            "{at}: no commit in the history of HEAD has the subject `{}`; correct the subject or drop the entry",
                            e.subject
                        ),
                        many => bail!(
                            "{at}: {} commits have the subject `{}`; name the one meant in `commit`",
                            many.len(),
                            e.subject
                        ),
                    }
                }
            }
        };
        out.push(FlowChange {
            subject: e.subject,
            commit,
            date: e.date,
            text: e.text,
            stages: e.stages,
            known,
        });
    }
    if let Some(h) = history {
        // `git log` lists the newest first, so a larger place is older.
        let place = |c: &FlowChange| h.iter().position(|(x, _)| *x == c.commit);
        out.sort_by_cached_key(|c| (c.date.clone(), std::cmp::Reverse(place(c))));
    }
    Ok(out)
}

/// Puts the flow changes into `out`, and on every run the indexes of the known changes that
/// `contains(change, run)` says its commit holds.
pub(crate) fn add_flow_changes(
    out: &mut Output,
    changes: Vec<FlowChange>,
    contains: &dyn Fn(&str, &str) -> bool,
) {
    for suite in out.suites.values_mut() {
        for t in suite.targets.values_mut() {
            for r in &mut t.runs {
                r.flow_changes = changes
                    .iter()
                    .enumerate()
                    .filter(|(_, c)| c.known && contains(&c.commit, &r.commit))
                    .map(|(i, _)| i)
                    .collect();
            }
        }
    }
    out.flow_changes = changes;
}

#[derive(Debug, Serialize)]
struct GitInfo {
    /// Whether `on_main` could be computed.
    available: bool,
    main_ref: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    note: Option<String>,
}

#[derive(Debug, Serialize)]
struct Thresholds {
    cpu_pct: f64,
    quiet_load_per_core: f64,
}

#[derive(Debug, Serialize)]
struct Suite {
    targets: BTreeMap<String, Target>,
}

#[derive(Debug, Serialize)]
struct Target {
    /// The kind of sweep of the target: `pnr`.
    kind: &'static str,
    /// The host of the latest run (`Machine::host_key`): the one the trends and the changed list
    /// follow.
    host_id: String,
    runs: Vec<Run>,
    changed: Changed,
}

#[derive(Debug, Serialize, Default)]
struct Changed {
    /// The ids of the two runs that were compared; absent when fewer than two qualify.
    #[serde(skip_serializing_if = "Option::is_none")]
    from: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    to: Option<String>,
    items: Vec<Change>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(crate) enum ChangeKind {
    NewlyOk,
    NewlyFailing,
    Cpu,
    Equiv,
    /// A metric of the registry moved in the worse direction by more than its `change`; `key` is
    /// the key of the row's `metrics`.
    Metric {
        key: String,
    },
    /// The wall time of a phase of a step is above `PHASE_FACTOR` times the median of the runs
    /// before it (`phase_changes`).
    Phase {
        step: String,
        path: String,
    },
}

#[derive(Debug, Serialize, PartialEq)]
pub(crate) struct Change {
    design_id: String,
    #[serde(flatten)]
    kind: ChangeKind,
    #[serde(skip_serializing_if = "Option::is_none")]
    from_status: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    to_status: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    from: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    to: Option<f64>,
    /// The change in percent of `from`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pct: Option<f64>,
}

#[derive(Debug, Serialize, Clone, Default)]
pub(crate) struct Run {
    /// The sweep id: the file name without `.json`.
    id: String,
    /// The path relative to the workspace root.
    file: String,
    commit: String,
    dirty: bool,
    /// Whether the commit is reachable from `origin/main`; absent when `git` could not say.
    #[serde(skip_serializing_if = "Option::is_none")]
    on_main: Option<bool>,
    /// From the UTC stamp of the file name.
    date: String,
    /// `Machine::host_key`: the hardware, not the machine id.
    host_id: String,
    cores: u64,
    /// The one-minute load average at the start of the first row.
    #[serde(skip_serializing_if = "Option::is_none")]
    load: Option<f64>,
    marks: Vec<&'static str>,
    /// The indexes of the flow changes (`Output::flow_changes`) that the commit contains.
    flow_changes: Vec<usize>,
    rows: Vec<Row>,
}

#[derive(Debug, Serialize, Clone, PartialEq, Default)]
pub(crate) struct Row {
    design_id: String,
    status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    failed_step: Option<String>,
    /// The stage of `failed_step` ([`FLOW_STAGES`]); absent for a step the flow does not know,
    /// which the pages read as a failure in the first stage.
    #[serde(skip_serializing_if = "Option::is_none")]
    failed_stage: Option<&'static str>,
    /// The last stage the design was asked to run ([`asked_until`]), a stage of
    /// [`FLOW_STAGES`]. A stage after it was not run: it is neither ok nor failed.
    until: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    error_code: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    cells: Option<u64>,
    /// The clock period the run used, in ns (the constraint file of the flow; the period of the
    /// columns at the design period). Absent in a file from before the field.
    #[serde(skip_serializing_if = "Option::is_none")]
    clock_period_ns: Option<f64>,
    /// The placement and clock tree columns of a pnr row.
    #[serde(flatten)]
    pnr: PnrColumns,
    /// The wall time, CPU time and peak memory of the steps of each stage of the last run
    /// (`stage_<stage>_wall_s`, `_cpu_s`, `_max_rss_mib`; [`stage_costs`]): the steps of a stage
    /// are on its page only, and the sum over the stages is the whole flow.
    #[serde(flatten)]
    stage_costs: BTreeMap<String, f64>,
    wall_s: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    cpu_s: Option<f64>,
    max_rss_mib: u64,
    /// The most designs that ran at the same time as this one (`--jobs`); absent when it ran
    /// alone. Sharing the machine raises wall and CPU time, so the times of a row with designs
    /// beside it are never compared with other runs (`changes`, `phase_changes`).
    #[serde(skip_serializing_if = "is_zero")]
    beside: u32,
    /// The design was resumed from a snapshot after a lost machine: its times are the sums of
    /// two runs on two machines, never compared with other runs.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    resumed: bool,
    /// The numbers of the registry (`bench/metrics.toml`): every numeric leaf of the step outputs
    /// and the cost of every step, by key. Absent for what the run did not measure.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    metrics: BTreeMap<String, f64>,
    /// The keys of `metrics` in the order of the outputs; the pages list an entry with a `*` in
    /// it.
    #[serde(skip)]
    metric_order: Vec<String>,
    /// The phases of every step of the run (the one at `--threads` for a pnr row), in flow order;
    /// absent when the run recorded none.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    phases: Vec<StepPhase>,
    /// The thread count of the run the times and phases are from; absent in a file from before
    /// the field.
    #[serde(skip_serializing_if = "Option::is_none")]
    threads: Option<u32>,
    /// The verdict of the netlist check; absent when the run did not check.
    #[serde(skip_serializing_if = "Option::is_none")]
    equiv: Option<String>,
    marks: Vec<&'static str>,
}

// ---------------------------------------------------------------------------------------
// Reading

/// Whether `n` is 0 (the field `beside` is left out then).
#[allow(
    clippy::trivially_copy_pass_by_ref,
    reason = "the signature serde needs"
)]
fn is_zero(n: &u32) -> bool {
    *n == 0
}

/// `-0.0` becomes `0.0`.
fn norm(f: f64) -> f64 {
    if f == 0.0 { 0.0 } else { f }
}

/// The one-minute load average of a `/proc/loadavg` triple.
fn load1(s: &str) -> Option<f64> {
    s.split_whitespace().next()?.parse().ok()
}

/// `20261028T182304Z` as `2026-10-28T18:23:04Z`; `None` if `stamp` is not a stamp.
pub(crate) fn stamp_date(stamp: &str) -> Option<String> {
    let b = stamp.as_bytes();
    let ok = b.len() == 16
        && b[8] == b'T'
        && b[15] == b'Z'
        && b[..8].iter().chain(&b[9..15]).all(u8::is_ascii_digit);
    ok.then(|| {
        format!(
            "{}-{}-{}T{}:{}:{}Z",
            &stamp[..4],
            &stamp[4..6],
            &stamp[6..8],
            &stamp[9..11],
            &stamp[11..13],
            &stamp[13..15]
        )
    })
}

/// One parsed file, before the `git` flags.
struct Parsed {
    suite: String,
    target: String,
    kind: &'static str,
    stamp: String,
    run: Run,
}

/// The placement and clock tree columns of a pnr row (`pulp/pnr.rs`); each is absent when its
/// step did not finish or the flow has no clock tree steps.
#[derive(Debug, Serialize, Clone, PartialEq, Default)]
struct PnrColumns {
    /// The wirelength after detailed placement, in database units.
    #[serde(skip_serializing_if = "Option::is_none")]
    hpwl_dbu: Option<f64>,
    /// The wirelength after the second repair, in database units.
    #[serde(skip_serializing_if = "Option::is_none")]
    hpwl_after_repair_dbu: Option<f64>,
    /// The wirelength of the final check, after the clock tree.
    #[serde(skip_serializing_if = "Option::is_none")]
    hpwl_after_cts_dbu: Option<f64>,
    /// The wirelength of the final check over the usable routing capacity.
    #[serde(skip_serializing_if = "Option::is_none")]
    wire_ratio: Option<f64>,
    /// The demand of the global route over the usable routing capacity.
    #[serde(skip_serializing_if = "Option::is_none")]
    demand_ratio: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    cts_skew_ps: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    cts_latency_min_ps: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    cts_latency_max_ps: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    cts_buffers: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    cts_buffer_area_um2: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    cts_wire_dbu: Option<i64>,
    /// The global route of `groute`; each absent when the step did not finish or the flow does
    /// not route.
    #[serde(skip_serializing_if = "Option::is_none")]
    route_overflow_um: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    route_overflow_gcell_layers: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    route_peak_utilisation: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    route_grid_wirelength_um: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    route_run_wirelength_um: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    route_vias: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    route_iterations: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    route_wall_s: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    route_max_rss_mib: Option<u64>,
}

/// The row of a pnr sweep: the time and memory are those of its last run (the one at
/// `--threads`).
fn pnr_row(r: &pnr::Row, registry: &Registry) -> Result<Row> {
    let last_steps: &[synth::StepRow] = r.runs.last().map_or(&[], |x| x.steps.as_slice());
    let last = r.runs.last();
    let c = r.cts.as_ref();
    let g = r.route.as_ref();
    let steps: Vec<StepCost> = r
        .runs
        .iter()
        .flat_map(|run| run.steps.iter().map(|s| step_cost(s, run.threads)))
        .collect();
    let (metrics, metric_order) = registry
        .flatten_ordered(&r.outputs, &steps, last.map_or(0, |x| x.threads))
        .with_context(|| format!("the row {}", r.design_id))?;
    // A row whose netlist check did not prove the netlist equivalent.
    let mut marks = Vec::new();
    if r.equiv.as_ref().is_some_and(|e| e.status != EQUIV_OK) {
        marks.push(MARK_NOT_PROVED);
    }
    Ok(Row {
        design_id: r.design_id.clone(),
        status: r.status.as_str().to_owned(),
        failed_step: r.failed_step.clone(),
        failed_stage: r.failed_step.as_deref().and_then(pnr::stage_of),
        until: asked_until(r),
        error_code: r.error_code.clone(),
        cells: r.cells,
        clock_period_ns: period_ns(r.clock_period_ps),
        pnr: PnrColumns {
            hpwl_dbu: r.hpwl_dbu.map(norm),
            hpwl_after_repair_dbu: r.hpwl_after_repair_dbu.map(norm),
            hpwl_after_cts_dbu: r.hpwl_after_cts_dbu.map(norm),
            wire_ratio: r.wire_ratio().map(norm),
            demand_ratio: r.demand_ratio().map(norm),
            cts_skew_ps: c.and_then(|c| c.skew_ps).map(norm),
            cts_latency_min_ps: c.and_then(|c| c.latency_min_ps).map(norm),
            cts_latency_max_ps: c.and_then(|c| c.latency_max_ps).map(norm),
            cts_buffers: c.map(|c| c.buffers),
            cts_buffer_area_um2: c.map(|c| norm(c.buffer_area_um2)),
            cts_wire_dbu: c.map(|c| c.wire_dbu),
            route_overflow_um: g.map(|g| norm(g.overflow_um)),
            route_overflow_gcell_layers: g.map(|g| g.overflow_gcell_layers),
            route_peak_utilisation: g.map(|g| norm(g.peak_utilisation)),
            route_grid_wirelength_um: g.map(|g| norm(g.grid_wirelength_um)),
            route_run_wirelength_um: g.map(|g| norm(g.run_wirelength_um)),
            route_vias: g.map(|g| g.vias),
            route_iterations: g.map(|g| g.iterations),
            route_wall_s: g.map(|g| norm(g.wall_s)),
            route_max_rss_mib: g.map(|g| g.max_rss_mib),
        },
        stage_costs: stage_costs(last_steps),
        wall_s: norm(last.map_or(0.0, |x| x.wall_s)),
        cpu_s: last.map(|x| norm(x.cpu_s)),
        max_rss_mib: last.map_or(0, |x| x.max_rss_mib),
        beside: r.beside,
        resumed: r.resumed.is_some(),
        metrics,
        metric_order,
        phases: last.map_or_else(Vec::new, |x| step_phases(&x.steps, x.threads)),
        threads: last.map(|x| x.threads).filter(|&n| n > 0),
        equiv: r.equiv.as_ref().map(|e| e.status.clone()),
        marks,
    })
}

/// The last stage a design was asked to run: the field `until` of the row, the last stage of the
/// flow for a row without one (a recorded run before the field). This is the one place that reads
/// it. A name that is no stage of the pages is a row of another version and counts as the whole flow.
fn asked_until(r: &pnr::Row) -> &'static str {
    r.until
        .as_deref()
        .and_then(|u| FLOW_STAGES.iter().copied().find(|s| *s == u))
        .unwrap_or(FLOW_STAGES[FLOW_STAGES.len() - 1])
}

/// The cost of the steps of each stage of a run: wall and CPU time summed, peak memory the
/// largest of the steps, under `stage_<stage>_wall_s`, `stage_<stage>_cpu_s` and
/// `stage_<stage>_max_rss_mib`. A stage with no step in the run has no keys, so a page shows a gap,
/// not a zero. A step the flow does not know ([`pnr::stage_of`]) is in no stage.
fn stage_costs(steps: &[synth::StepRow]) -> BTreeMap<String, f64> {
    let mut out: BTreeMap<String, f64> = BTreeMap::new();
    for s in steps {
        let Some(stage) = pnr::stage_of(&s.step) else {
            continue;
        };
        *out.entry(format!("stage_{stage}_wall_s")).or_insert(0.0) += s.wall_s;
        *out.entry(format!("stage_{stage}_cpu_s")).or_insert(0.0) += s.cpu_s;
        let rss = out
            .entry(format!("stage_{stage}_max_rss_mib"))
            .or_insert(0.0);
        *rss = rss.max(f64::from(u32::try_from(s.max_rss_mib).unwrap_or(u32::MAX)));
    }
    for v in out.values_mut() {
        *v = norm(*v);
    }
    out
}

/// One phase of a step in `benchmarks.json`.
#[derive(Debug, Serialize, Clone, PartialEq)]
pub(crate) struct StepPhase {
    /// The flow step the phase ran in.
    step: String,
    path: String,
    calls: u64,
    wall_s: f64,
    cpu_s: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    one_thread_s: Option<f64>,
    /// Set on a row whose CPU time exceeds its wall time times the threads of the run (plus
    /// `GAP_TOLERANCE`): the two were not measured over the same work, so the page draws no
    /// efficiency for it.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    measurement_gap: bool,
}

/// The part of the product of wall time and threads that the CPU time of a row may exceed
/// before the row is a measurement gap.
const GAP_TOLERANCE: f64 = 0.05;

/// The path of the part of a step with no phase of its own: the time of the step outside its
/// phases.
const OTHER_PHASE: &str = "(other)";

/// The rows of the run-time page for the steps of a run, in step order. A step with no phase has
/// one row named as the step, with its wall and CPU time. A step with phases has its phases and
/// a row `(other)` with the time outside its top-level phases (a path without a slash; the
/// nested ones are inside their parent), negative parts clamped to 0. The row `(other)` is a
/// measurement gap when its CPU time is above its wall time times `threads` plus `GAP_TOLERANCE`
/// (it is the difference of two separate measurements); `threads` 0 sets no gap.
fn step_phases(steps: &[synth::StepRow], threads: u32) -> Vec<StepPhase> {
    let mut out = Vec::new();
    for s in steps {
        if s.phases.is_empty() {
            out.push(StepPhase {
                step: s.step.clone(),
                path: s.step.clone(),
                calls: 1,
                wall_s: norm(s.wall_s),
                cpu_s: norm(s.cpu_s),
                one_thread_s: None,
                measurement_gap: false,
            });
            continue;
        }
        let top = s.phases.iter().filter(|p| !p.path.contains('/'));
        let (wall, cpu) = top.fold((0.0, 0.0), |(w, c), p| (w + p.wall_s, c + p.cpu_s));
        out.extend(s.phases.iter().map(|p| StepPhase {
            step: s.step.clone(),
            path: p.path.clone(),
            calls: p.calls,
            wall_s: norm(p.wall_s),
            cpu_s: norm(p.cpu_s),
            one_thread_s: p.one_thread_s.map(norm),
            measurement_gap: false,
        }));
        let (other_wall, other_cpu) = ((s.wall_s - wall).max(0.0), (s.cpu_s - cpu).max(0.0));
        out.push(StepPhase {
            step: s.step.clone(),
            path: OTHER_PHASE.to_owned(),
            calls: 1,
            wall_s: norm(other_wall),
            cpu_s: norm(other_cpu),
            one_thread_s: None,
            measurement_gap: threads > 0
                && other_cpu > other_wall * f64::from(threads) * (1.0 + GAP_TOLERANCE),
        });
    }
    out
}

/// The cost of one step of a run.
fn step_cost(s: &synth::StepRow, threads: u32) -> StepCost {
    StepCost {
        step: s.step.clone(),
        threads,
        wall_s: s.wall_s,
        cpu_s: s.cpu_s,
        max_rss_mib: f64::from(u32::try_from(s.max_rss_mib).unwrap_or(u32::MAX)),
        #[allow(
            clippy::cast_precision_loss,
            reason = "a size in bytes, far below 2^53"
        )]
        output_bytes: s.output_bytes.map(|b| b as f64),
    }
}

/// A period in ps as ns.
fn period_ns(ps: Option<u64>) -> Option<f64> {
    #[allow(
        clippy::cast_precision_loss,
        reason = "a period in ps is far below 2^52"
    )]
    ps.map(|p| p as f64 / 1000.0)
}

/// The fields of a sweep header that both writers share.
struct Header {
    id: String,
    target: String,
    commit: String,
    dirty: bool,
    version: u32,
    current: u32,
    machine: results::Machine,
    load: Option<f64>,
}

/// Parses the file `rel` (relative to `bench/results`) with the type of its writer.
#[allow(
    clippy::too_many_lines,
    reason = "one reading per writer type, with the header of each"
)]
fn parse_file(rel: &Path, text: &str, registry: &Registry) -> Result<Parsed> {
    let parts: Vec<&str> = rel
        .iter()
        .map(|p| p.to_str().context("the path is not UTF-8"))
        .collect::<Result<_>>()?;
    let [suite @ .., target, name] = parts.as_slice() else {
        bail!("a result file lives in <suite>/<target>/<file>");
    };
    if suite.is_empty() {
        bail!("a result file lives in <suite>/<target>/<file>");
    }
    let id = name
        .strip_suffix(".json")
        .context("a result file name ends in .json")?;
    let stamp = id.get(..16).unwrap_or_default();
    let date = stamp_date(stamp).context("the file name does not start with a UTC stamp")?;
    if id.get(16..) != Some(&format!("-{target}")[..]) {
        bail!("the file name is not <stamp>-{target}.json");
    }
    let value: serde_json::Value = serde_json::from_str(text).context("not JSON")?;
    // The place-and-route sweeps are the corpus results; their target says which kind of sweep
    // the file is.
    let is_pnr = [
        "sc-pnr-",
        "orfs-pnr-",
        "sc-front-",
        "orfs-front-",
        "sc-frontat-",
        "orfs-frontat-",
        "sc-allout-",
    ]
    .iter()
    .any(|p| target.starts_with(p));
    if !is_pnr {
        bail!("the target {target} is not a place-and-route sweep");
    }
    let s: pnr::Sweep = serde_json::from_value(value).context("not a pnr sweep")?;
    let h = Header {
        id: s.id,
        target: s.target_id,
        commit: s.siliconcraft_commit,
        dirty: s.siliconcraft_dirty,
        version: s.schema_version,
        current: pnr::SCHEMA_VERSION,
        machine: s.machine,
        load: s.rows.first().and_then(|r| load1(&r.loadavg_start)),
    };
    let rows = s
        .rows
        .iter()
        .map(|r| pnr_row(r, registry))
        .collect::<Result<Vec<_>>>()?;
    // Older versions are read with the current struct; a real bump keeps the old struct.
    if h.version == 0 || h.version > h.current {
        bail!(
            "schema version {} is not between 1 and {}",
            h.version,
            h.current
        );
    }
    if h.id != id || h.target != *target {
        bail!("the sweep id or target inside the file differs from its name");
    }
    let mut marks = Vec::new();
    if h.dirty {
        marks.push(MARK_DIRTY);
    }
    Ok(Parsed {
        suite: suite.join("/"),
        target: (*target).to_owned(),
        kind: "pnr",
        stamp: stamp.to_owned(),
        run: Run {
            id: id.to_owned(),
            file: format!("{RESULTS_ROOT}/{}", rel.to_string_lossy()),
            commit: h.commit,
            dirty: h.dirty,
            on_main: None,
            date,
            host_id: h.machine.host_key(),
            cores: h.machine.cores,
            load: h.load.map(norm),
            marks,
            flow_changes: Vec::new(),
            rows,
        },
    })
}

/// The recorded runs under `dir` as (path relative to `dir`, text), in path order. A run is a
/// result file (`*.json`) or an entry (`*.toml`, read as the file it names, see
/// `result_store`) and is given with the name of its result file; any other file is given as it
/// is, so the build can name it.
fn read_dir(dir: &Path, loader: &Loader) -> Result<Vec<(PathBuf, String)>> {
    fn walk(
        base: &Path,
        dir: &Path,
        loader: &Loader,
        out: &mut Vec<(PathBuf, String)>,
    ) -> Result<()> {
        let rel = |p: &Path| -> Result<PathBuf> { Ok(p.strip_prefix(base)?.to_path_buf()) };
        let mut subs = Vec::new();
        for run in result_store::list(dir)? {
            let text = loader.text(&run)?;
            out.push((rel(&dir.join(run.name()))?, text));
        }
        let mut entries: Vec<_> = std::fs::read_dir(dir)
            .with_context(|| format!("cannot read {}", dir.display()))?
            .collect::<std::io::Result<_>>()?;
        entries.sort_by_key(std::fs::DirEntry::file_name);
        for e in entries {
            let path = e.path();
            if e.file_type()?.is_dir() {
                subs.push(path);
                continue;
            }
            let name = e.file_name().to_string_lossy().into_owned();
            if name.ends_with(result_store::FILE_SUFFIX)
                || name.ends_with(result_store::ENTRY_SUFFIX)
            {
                continue;
            }
            let text = std::fs::read_to_string(&path)
                .with_context(|| format!("cannot read {}", path.display()))?;
            out.push((rel(&path)?, text));
        }
        for s in subs {
            walk(base, &s, loader, out)?;
        }
        Ok(())
    }
    let mut out = Vec::new();
    if dir.is_dir() {
        walk(dir, dir, loader, &mut out)?;
    }
    Ok(out)
}

// ---------------------------------------------------------------------------------------
// Building

/// Checks a result file that no page draws: a stored front or grade below `corpus`. False for any other file.
fn check_stored(rel: &Path, text: &str) -> Result<bool> {
    let context = || format!("{RESULTS_ROOT}/{}", rel.display());
    if let Ok(inside) = rel.strip_prefix("corpus") {
        let folder = inside.iter().next().and_then(|c| c.to_str()).unwrap_or("");
        if folder.starts_with(crate::pulp::front::STORE_PREFIX) {
            crate::pulp::front::validate(inside, text).with_context(context)?;
            return Ok(true);
        }
        if folder.starts_with(crate::pulp::grade::STORE_PREFIX) {
            crate::pulp::grade::validate(inside, text).with_context(context)?;
            return Ok(true);
        }
    }
    if let Ok(inside) = rel.strip_prefix(crate::timing::stage_bench::SUITE) {
        crate::timing::stage_bench::validate(inside, text).with_context(context)?;
        return Ok(true);
    }
    Ok(false)
}

/// The runs as the output. `on_main` says for a commit whether it is reachable from main
/// (`None`: `git` cannot say); `git_note` explains why when it cannot.
pub(crate) fn build(
    files: &[(PathBuf, String)],
    on_main: &dyn Fn(&str) -> Option<bool>,
    git_note: Option<String>,
    registry: &Registry,
) -> Result<Output> {
    let mut parsed = Vec::new();
    for (rel, text) in files {
        // The stored fronts and grades of `bench corpus pnr --front-summary` are read and checked
        // here; no page draws them.
        if check_stored(rel, text)? {
            continue;
        }
        parsed.push(
            parse_file(rel, text, registry)
                .with_context(|| format!("{RESULTS_ROOT}/{}", rel.display()))?,
        );
    }
    parsed.sort_by(|a, b| {
        (&a.stamp, &a.target, &a.run.file).cmp(&(&b.stamp, &b.target, &b.run.file))
    });
    let mut suites: BTreeMap<String, BTreeMap<String, (&'static str, Vec<Run>)>> = BTreeMap::new();
    // The steps whose cost the rows carry: the entries `cost.*.<measure>` are listed for them.
    let mut cost_steps = BTreeSet::new();
    // The keys of all rows, in the order they were first recorded.
    let mut row_keys: Vec<String> = Vec::new();
    let mut seen_keys: BTreeSet<String> = BTreeSet::new();
    for mut p in parsed {
        for k in p.run.rows.iter().flat_map(|r| &r.metric_order) {
            if seen_keys.insert(k.clone()) {
                row_keys.push(k.clone());
            }
        }
        cost_steps.extend(
            p.run
                .rows
                .iter()
                .flat_map(|r| r.metrics.keys())
                .filter_map(|k| {
                    k.strip_prefix("cost.")?
                        .split('.')
                        .next()
                        .map(str::to_owned)
                }),
        );
        p.run.on_main = on_main(&p.run.commit);
        if p.run.on_main == Some(false) {
            p.run.marks.insert(0, MARK_OFF_MAIN);
        }
        suites
            .entry(p.suite)
            .or_default()
            .entry(p.target)
            .or_insert((p.kind, Vec::new()))
            .1
            .push(p.run);
    }
    let suites = suites
        .into_iter()
        .map(|(name, targets)| {
            let targets = targets
                .into_iter()
                .map(|(t, (kind, runs))| {
                    let host_id = runs.last().map(|r| r.host_id.clone()).unwrap_or_default();
                    let changed = changed_list(&runs, &host_id, registry);
                    (
                        t,
                        Target {
                            kind,
                            host_id,
                            runs,
                            changed,
                        },
                    )
                })
                .collect();
            (name, Suite { targets })
        })
        .collect();
    let metrics = registry.listed(&cost_steps, &row_keys)?;
    Ok(Output {
        git: GitInfo {
            available: git_note.is_none(),
            main_ref: MAIN_REF,
            note: git_note,
        },
        thresholds: Thresholds {
            cpu_pct: CPU_CHANGE_PCT,
            quiet_load_per_core: QUIET_LOAD_PER_CORE,
        },
        flow_changes: Vec::new(),
        metrics,
        ppa_goals: None,
        suites,
    })
}

/// The runs that the changed list may compare: clean, on main, from `host`.
fn comparable(r: &Run, host: &str) -> bool {
    !r.dirty && r.on_main == Some(true) && r.host_id == host
}

/// The changes between the last two comparable runs of `runs` (in order).
fn changed_list(runs: &[Run], host: &str, registry: &Registry) -> Changed {
    let mut it = runs.iter().rev().filter(|r| comparable(r, host));
    let (Some(to), Some(from)) = (it.next(), it.next()) else {
        return Changed::default();
    };
    let mut items = changes(from, to, registry);
    let all: Vec<&Run> = runs.iter().filter(|r| comparable(r, host)).collect();
    let at = all.iter().position(|r| r.id == to.id).unwrap_or(0);
    items.extend(phase_changes(&all[..at], to));
    Changed {
        from: Some(from.id.clone()),
        to: Some(to.id.clone()),
        items,
    }
}

/// Whether the run started on a quiet host.
#[allow(clippy::cast_precision_loss, reason = "a core count")]
fn quiet(r: &Run) -> bool {
    r.cores > 0
        && r.load
            .is_some_and(|l| l / (r.cores as f64) < QUIET_LOAD_PER_CORE)
}

/// The percent by which `to` differs from `from`; `None` if `from` is zero and `to` is not.
fn pct(from: f64, to: f64) -> Option<f64> {
    if from == 0.0 {
        return (to == 0.0).then_some(0.0);
    }
    Some(norm((to - from) / from * 100.0))
}

/// Whether `to` differs from `from` by more than `limit` percent.
fn moved(from: f64, to: f64, limit: f64) -> bool {
    pct(from, to).is_none_or(|p| p.abs() > limit)
}

/// Whether a metric moved from `a` to `b` in the worse direction by more than its `change`. A
/// move from 0 is beyond any percentage.
fn worse_beyond(metric: &Metric, was: f64, now: f64) -> bool {
    let delta = now - was;
    let worse = match metric.better {
        Better::Lower => delta > 0.0,
        Better::Higher => delta < 0.0,
        Better::None => false,
    };
    worse
        && match metric.change {
            Some(Limit::Abs(limit)) => delta.abs() > limit,
            Some(Limit::Pct(limit)) => was == 0.0 || delta.abs() / was.abs() * 100.0 > limit,
            None => false,
        }
}

/// The changes from `from` to `to`, in the order of the rows of `to`. A design that only one of
/// the runs has is not compared.
pub(crate) fn changes(from: &Run, to: &Run, registry: &Registry) -> Vec<Change> {
    let before: BTreeMap<&str, &Row> = from
        .rows
        .iter()
        .map(|r| (r.design_id.as_str(), r))
        .collect();
    let cpu_ok = quiet(from) && quiet(to);
    let mut out = Vec::new();
    for r in &to.rows {
        let Some(p) = before.get(r.design_id.as_str()) else {
            continue;
        };
        let (was_ok, is_ok) = (p.status == "ok", r.status == "ok");
        if was_ok != is_ok {
            out.push(Change {
                design_id: r.design_id.clone(),
                kind: if is_ok {
                    ChangeKind::NewlyOk
                } else {
                    ChangeKind::NewlyFailing
                },
                from_status: Some(p.status.clone()),
                to_status: Some(r.status.clone()),
                from: None,
                to: None,
                pct: None,
            });
            continue;
        }
        // A run that checks equivalence is compared by its verdict only.
        if p.equiv.is_some() || r.equiv.is_some() {
            if p.equiv != r.equiv {
                out.push(Change {
                    design_id: r.design_id.clone(),
                    kind: ChangeKind::Equiv,
                    from_status: p.equiv.clone(),
                    to_status: r.equiv.clone(),
                    from: None,
                    to: None,
                    pct: None,
                });
            }
            continue;
        }
        if !is_ok {
            continue;
        }
        let metric = |kind, a: Option<f64>, b: Option<f64>, limit| {
            let (a, b) = (a?, b?);
            moved(a, b, limit).then(|| Change {
                design_id: r.design_id.clone(),
                kind,
                from_status: None,
                to_status: None,
                from: Some(a),
                to: Some(b),
                pct: pct(a, b),
            })
        };
        // The times of a design that shared the machine are not those of a lone run: a change of
        // `--jobs` is no change of the code. Only two lone rows are compared.
        let lone = p.beside == 0 && r.beside == 0 && !p.resumed && !r.resumed;
        if cpu_ok && lone {
            out.extend(metric(ChangeKind::Cpu, p.cpu_s, r.cpu_s, CPU_CHANGE_PCT));
        }
        for (key, &was) in &p.metrics {
            let (Some(&now), Some(Registered::Metric(m))) =
                (r.metrics.get(key), registry.lookup(key))
            else {
                continue;
            };
            if (m.host_bound && !(cpu_ok && lone)) || !worse_beyond(m, was, now) {
                continue;
            }
            out.push(Change {
                design_id: r.design_id.clone(),
                kind: ChangeKind::Metric { key: key.clone() },
                from_status: None,
                to_status: None,
                from: Some(was),
                to: Some(now),
                pct: (was != 0.0).then(|| norm((now - was) / was.abs() * 100.0)),
            });
        }
    }
    out
}

/// The median of `v` (the mean of the middle two for an even count).
fn median(mut v: Vec<f64>) -> f64 {
    v.sort_by(f64::total_cmp);
    let n = v.len();
    if n % 2 == 1 {
        v[n / 2]
    } else {
        f64::midpoint(v[n / 2 - 1], v[n / 2])
    }
}

/// The phases of `to` whose wall time is above `PHASE_FACTOR` times the median of the same phase
/// in the last `PHASE_MEDIAN_RUNS` quiet runs of `before` (comparable runs, oldest first), and at
/// least `PHASE_MIN_WALL_S`. Nothing unless `to` was quiet too: wall time depends on the host. A
/// phase needs `PHASE_MIN_RUNS` earlier values.
pub(crate) fn phase_changes(before: &[&Run], to: &Run) -> Vec<Change> {
    if !quiet(to) {
        return Vec::new();
    }
    let quiet_before: Vec<&Run> = before.iter().copied().filter(|r| quiet(r)).collect();
    let recent = &quiet_before[quiet_before.len().saturating_sub(PHASE_MEDIAN_RUNS)..];
    let mut out = Vec::new();
    for r in &to.rows {
        // A design that shared the machine is timed against nothing; the earlier lone rows
        // only count for a lone one.
        if r.beside > 0 || r.resumed {
            continue;
        }
        for p in &r.phases {
            if p.wall_s < PHASE_MIN_WALL_S {
                continue;
            }
            let was: Vec<f64> = recent
                .iter()
                .filter_map(|run| run.rows.iter().find(|x| x.design_id == r.design_id))
                .filter(|x| x.beside == 0 && !x.resumed)
                .filter_map(|x| {
                    x.phases
                        .iter()
                        .find(|q| q.step == p.step && q.path == p.path)
                })
                .map(|q| q.wall_s)
                .collect();
            if was.len() < PHASE_MIN_RUNS {
                continue;
            }
            let med = median(was);
            if p.wall_s > PHASE_FACTOR * med {
                out.push(Change {
                    design_id: r.design_id.clone(),
                    kind: ChangeKind::Phase {
                        step: p.step.clone(),
                        path: p.path.clone(),
                    },
                    from_status: None,
                    to_status: None,
                    from: Some(med),
                    to: Some(p.wall_s),
                    pct: pct(med, p.wall_s),
                });
            }
        }
    }
    out
}

// ---------------------------------------------------------------------------------------
// `git`

fn git_code(root: &Path, args: &[&str]) -> Option<i32> {
    Command::new("git")
        .arg("-C")
        .arg(root)
        .args(args)
        .output()
        .ok()
        .and_then(|o| o.status.code())
}

/// Why `on_main` cannot be computed, or `None` when it can.
fn on_main_unavailable(root: &Path) -> Option<String> {
    match git_code(root, &["rev-parse", "--verify", "--quiet", MAIN_REF]) {
        Some(0) => None,
        Some(_) => Some(format!("git has no {MAIN_REF}; on_main is not computed")),
        None => Some("git is not available; on_main is not computed".to_owned()),
    }
}

/// Whether `commit` is reachable from [`MAIN_REF`]. A commit that `git` does not know is not.
fn reachable(root: &Path, commit: &str) -> Option<bool> {
    // The text comes from a file: only a full hash is handed to the tool, never an option.
    if commit.len() != 40 || !commit.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Some(false);
    }
    let code = git_code(root, &["merge-base", "--is-ancestor", commit, MAIN_REF])?;
    Some(code == 0)
}

/// The full hash of HEAD, or `None` when `git` cannot resolve it to 40 hex digits.
fn head_hash(root: &Path) -> Option<String> {
    let out = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(["rev-parse", "--verify", "HEAD"])
        .output()
        .ok()?;
    let h = String::from_utf8(out.stdout).ok()?.trim().to_owned();
    (out.status.success() && h.len() == 40 && h.bytes().all(|b| b.is_ascii_hexdigit())).then_some(h)
}

/// The decision of `--record`: `dirty` is the output of `git status --porcelain` (without the
/// result files), `head_on_main` whether HEAD is reachable from main.
pub(crate) fn check_record(dirty: &str, head_on_main: Option<bool>) -> Result<()> {
    if !dirty.trim().is_empty() {
        bail!(
            "--record needs a clean tree (a recorded run names one commit); commit or stash:\n{}",
            dirty.trim_end()
        );
    }
    match head_on_main {
        Some(true) => Ok(()),
        Some(false) => bail!(
            "--record needs HEAD to be reachable from {MAIN_REF}; merge first, or run without \
             --record to write under target/bench/"
        ),
        None => bail!(
            "--record cannot tell whether HEAD is on {MAIN_REF} (no git or no {MAIN_REF}); \
             `git fetch origin` or run without --record"
        ),
    }
}

/// Fails unless a recorded run is allowed here (see [`check_record`]).
pub(crate) fn require_recordable(root: &Path) -> Result<()> {
    let dirty = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(results::DIRTY_ARGS)
        .output()
        .context("--record needs git")?;
    if !dirty.status.success() {
        bail!("--record: `git status` failed");
    }
    let head_on_main = match on_main_unavailable(root) {
        Some(_) => None,
        None => head_hash(root).and_then(|h| reachable(root, &h)),
    };
    check_record(&String::from_utf8_lossy(&dirty.stdout), head_on_main)
}

// ---------------------------------------------------------------------------------------
// The step of `cargo xtask docs`

/// Reads `bench/results/` under `root` and returns the text of `benchmarks.json`. A run kept as
/// an entry is read from the result store (`result_store`).
pub(crate) fn generate(root: &Path) -> Result<String> {
    generate_from(root, &root.join(RESULTS_ROOT), &Loader::new(root))
}

/// [`generate`] with the recorded runs read from `results` through `loader`; the rest (git, the
/// registry, the flow changes) comes from `root`.
pub(crate) fn generate_from(root: &Path, results: &Path, loader: &Loader) -> Result<String> {
    let files: Vec<(PathBuf, String)> = read_dir(results, loader)?;
    let changes = parse_flow_changes(&read_flow_change_files(root)?)?;
    let registry = Registry::load(root)?;
    let note = on_main_unavailable(root);
    let mut main_of: BTreeMap<String, Option<bool>> = BTreeMap::new();
    if note.is_none() {
        // A file that does not parse is reported by `build` with its name.
        let commits: BTreeSet<String> = files
            .iter()
            .filter_map(|(rel, text)| parse_file(rel, text, &registry).ok().map(|p| p.run.commit))
            .collect();
        for c in commits {
            let r = reachable(root, &c);
            main_of.insert(c, r);
        }
    }
    let mut out = build(
        &files,
        &|c| main_of.get(c).copied().flatten(),
        note,
        &registry,
    )?;
    let history = history_of_head(root);
    if history.is_none() {
        println!(
            "note: git cannot list the history; the flow changes of {FLOW_CHANGES} mark no run"
        );
    }
    let changes = resolve_flow_changes(changes, history.as_deref())?;
    let ancestry = Ancestry::new(|run| ancestors(root, run));
    let contains = |change: &str, run: &str| ancestry.has(run, change);
    add_flow_changes(&mut out, changes, &contains);
    out.ppa_goals = Some(Goals::load(root)?);
    Ok(serde_json::to_string_pretty(&out)? + "\n")
}

/// Which commits a run holds: the history of each run is listed once, when it is first asked for.
/// There are many flow changes for each run, and a `git` process for each pair of them took most of
/// the time of the page.
struct Ancestry<F> {
    /// The commit and all its ancestors.
    list: F,
    seen: RefCell<BTreeMap<String, BTreeSet<String>>>,
}

impl<F: Fn(&str) -> BTreeSet<String>> Ancestry<F> {
    fn new(list: F) -> Self {
        Self {
            list,
            seen: RefCell::new(BTreeMap::new()),
        }
    }

    /// Whether `commit` is `run` or an ancestor of it.
    fn has(&self, run: &str, commit: &str) -> bool {
        let mut seen = self.seen.borrow_mut();
        let all = seen
            .entry(run.to_owned())
            .or_insert_with(|| (self.list)(run));
        all.contains(commit)
    }
}

/// The commit `commit` and all its ancestors; none when `git` does not know it.
fn ancestors(root: &Path, commit: &str) -> BTreeSet<String> {
    // The text comes from a file: only a full hash is handed to the tool, never an option.
    if commit.len() != 40 || !commit.bytes().all(|b| b.is_ascii_hexdigit()) {
        return BTreeSet::new();
    }
    let out = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(["rev-list", commit, "--"])
        .output();
    let Ok(out) = out else {
        return BTreeSet::new();
    };
    if !out.status.success() {
        return BTreeSet::new();
    }
    let text = String::from_utf8_lossy(&out.stdout);
    text.lines().map(str::to_owned).collect()
}

/// The hash and subject of every commit of HEAD, or `None` when `git` cannot list them.
fn history_of_head(root: &Path) -> Option<Vec<(String, String)>> {
    let out = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(["log", "--format=%H%x1f%s", "HEAD"])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8(out.stdout).ok()?;
    Some(
        text.lines()
            .filter_map(|l| {
                let (h, s) = l.split_once('\u{1f}')?;
                Some((h.to_owned(), s.to_owned()))
            })
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    #[test]
    fn the_stage_a_design_was_asked_to_run_is_the_field_of_the_row() {
        let mut r = pnr::Row::blank("a.x", 1);
        // A row from before the field ran the whole flow.
        assert_eq!(asked_until(&r), "routing");
        for stage in FLOW_STAGES {
            r.until = Some(stage.to_owned());
            assert_eq!(asked_until(&r), stage);
        }
        r.until = Some("tape_out".to_owned());
        assert_eq!(asked_until(&r), "routing");
    }

    /// The registry of the repository: the recorded files and the rows with steps need it.
    fn repo_registry() -> Registry {
        Registry::load(&crate::workspace_root()).unwrap()
    }

    // The tests that do not look at the metrics read with the registry of the repository.
    fn build(
        files: &[(PathBuf, String)],
        on_main: &dyn Fn(&str) -> Option<bool>,
        note: Option<String>,
    ) -> Result<Output> {
        super::build(files, on_main, note, &repo_registry())
    }

    fn parse_file(rel: &Path, text: &str) -> Result<Parsed> {
        super::parse_file(rel, text, &repo_registry())
    }

    fn changes(from: &Run, to: &Run) -> Vec<Change> {
        super::changes(from, to, &repo_registry())
    }

    fn changed_list(runs: &[Run], host: &str) -> Changed {
        super::changed_list(runs, host, &repo_registry())
    }

    fn git(dir: &Path, args: &[&str]) -> String {
        let out = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}: {out:?}");
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    }

    fn commit_file(dir: &Path, name: &str) {
        std::fs::write(dir.join(name), name).unwrap();
        git(dir, &["add", name]);
        git(dir, &["commit", "-q", "-m", name]);
    }

    #[test]
    fn record_resolves_head_before_the_reachability_check() {
        let tmp = tempfile::tempdir().unwrap();
        let d = tmp.path();
        git(d, &["init", "-q"]);
        git(d, &["config", "user.name", "t"]);
        git(d, &["config", "user.email", "t@example.com"]);
        git(d, &["config", "commit.gpgsign", "false"]);
        commit_file(d, "a");
        let first = git(d, &["rev-parse", "HEAD"]);
        git(d, &["update-ref", "refs/remotes/origin/main", &first]);
        require_recordable(d).unwrap();

        // A change outside bench/results/ makes the tree dirty.
        std::fs::write(d.join("a"), "changed").unwrap();
        let e = require_recordable(d).unwrap_err().to_string();
        assert!(e.contains("needs a clean tree"), "{e}");
        git(d, &["checkout", "-q", "a"]);

        // A commit that main does not contain.
        commit_file(d, "b");
        let e = require_recordable(d).unwrap_err().to_string();
        assert!(e.contains("reachable from origin/main"), "{e}");
    }

    const FIRST: &str = r#"
subject = "fix(bench): keep the buffers"
commit = "1111111111111111111111111111111111111111"
date = "2026-11-07"
text = "Buffers kept through global placement."
stages = ["placement", "cts"]
"#;

    const SECOND: &str = r#"
subject = "fix(route): guide layer costs"
date = "2026-11-08"
text = "Guide layer costs."
stages = ["routing"]
"#;

    const FIRST_NAME: &str = "2026-11-07-keep-buffers.toml";
    const SECOND_NAME: &str = "2026-11-08-guide-costs.toml";

    /// The two files, with `from` replaced by `to` once in the text of the one that has it.
    fn flow_files(from: &str, to: &str) -> Vec<(String, String)> {
        let mut files = vec![
            (FIRST_NAME.to_owned(), FIRST.to_owned()),
            (SECOND_NAME.to_owned(), SECOND.to_owned()),
        ];
        for f in &mut files {
            f.1 = f.1.replacen(from, to, 1);
        }
        files
    }

    fn flow() -> Vec<FlowChangeEntry> {
        parse_flow_changes(&flow_files("", "")).unwrap()
    }

    fn hist(rows: &[(&str, &str)]) -> Vec<(String, String)> {
        rows.iter()
            .map(|(h, s)| ((*h).to_owned(), (*s).to_owned()))
            .collect()
    }

    #[test]
    fn the_flow_changes_are_read_and_checked() {
        let c = flow();
        assert_eq!(c.len(), 2);
        assert_eq!(c[0].file, FIRST_NAME);
        assert_eq!(c[0].stages, ["placement", "cts"]);
        assert_eq!(c[1].commit, None);
        let bad = |from: &str, to: &str, want: &str| {
            let e = format!(
                "{:#}",
                parse_flow_changes(&flow_files(from, to)).unwrap_err()
            );
            assert!(e.contains(want), "{want}: {e}");
        };
        bad(
            "1111111111111111111111111111111111111111",
            "1111111",
            &format!("{FIRST_NAME}: `1111111` is not a full commit hash"),
        );
        bad("fix(route): guide layer costs", " ", "the subject is empty");
        bad("2026-11-08", "8 Nov", "is not YYYY-MM-DD");
        bad("Guide layer costs.", " ", "the text is empty");
        bad(r#"["routing"]"#, "[]", "no stage");
        bad(
            r#"["routing"]"#,
            r#"["route"]"#,
            &format!("{SECOND_NAME}: stage `route` is not one of"),
        );
        bad(
            r#"["routing"]"#,
            r#"["routing", "routing"]"#,
            "stage `routing` twice",
        );
        bad(
            "stages = [\"routing\"]",
            "stages = [\"routing\"]\nkits = [\"asap7\"]",
            "unknown field `kits`",
        );
        bad(
            "text = \"Guide layer costs.\"\n",
            "",
            "missing field `text`",
        );
        bad(
            "subject = \"fix(route): guide layer costs\"\n",
            "",
            "missing field `subject`",
        );
    }

    #[test]
    fn a_subject_listed_in_two_files_is_an_error() {
        let e = parse_flow_changes(&flow_files(
            "fix(route): guide layer costs",
            "fix(bench): keep the buffers",
        ))
        .unwrap_err()
        .to_string();
        assert!(
            e.contains(&format!(
                "bench/flow-changes/{SECOND_NAME}: subject `fix(bench): keep the buffers` is listed twice (also in bench/flow-changes/{FIRST_NAME})"
            )),
            "{e}"
        );
    }

    #[test]
    fn a_bad_file_name_is_an_error() {
        for name in [
            "keep-buffers.toml",
            "2026-11-07.toml",
            "2026-11-07-.toml",
            "2026-11-07keep-buffers.toml",
            "2026-11-07-Keep_Buffers.toml",
            "2026-1-07-keep-buffers.toml",
        ] {
            let e = parse_flow_changes(&[(name.to_owned(), FIRST.to_owned())])
                .unwrap_err()
                .to_string();
            assert!(
                e.contains(&format!(
                    "bench/flow-changes/{name}: the name is not `YYYY-MM-DD-<slug>.toml`"
                )),
                "{name}: {e}"
            );
        }
    }

    #[test]
    fn a_name_with_another_day_than_the_date_is_an_error() {
        let e =
            parse_flow_changes(&[("2026-11-09-keep-buffers.toml".to_owned(), FIRST.to_owned())])
                .unwrap_err()
                .to_string();
        assert_eq!(
            e,
            "bench/flow-changes/2026-11-09-keep-buffers.toml: the name has the day 2026-11-09 but the date is 2026-11-07"
        );
    }

    #[test]
    fn a_file_that_is_not_toml_is_an_error() {
        let e = parse_flow_changes(&[("2026-11-07-keep-buffers.md".to_owned(), FIRST.to_owned())])
            .unwrap_err()
            .to_string();
        assert!(
            e.contains("bench/flow-changes/2026-11-07-keep-buffers.md: not a `*.toml` file"),
            "{e}"
        );
        // The reader of the folder refuses a subfolder too.
        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(tmp.path().join(FLOW_CHANGES).join("sub")).unwrap();
        let e = read_flow_change_files(tmp.path()).unwrap_err().to_string();
        assert!(e.contains("bench/flow-changes/sub: not a file"), "{e}");
    }

    #[test]
    fn the_changes_are_ordered_by_day_then_by_the_history() {
        // Three entries of one day: the file names order them one way, the history another.
        let one = |sub: &str, day: &str| {
            format!(
                "subject = \"{sub}\"\ndate = \"{day}\"\ntext = \"t\"\nstages = [\"placement\"]\n"
            )
        };
        let files = vec![
            ("2026-11-08-a.toml".to_owned(), one("s: a", "2026-11-08")),
            ("2026-11-08-b.toml".to_owned(), one("s: b", "2026-11-08")),
            ("2026-11-09-c.toml".to_owned(), one("s: c", "2026-11-09")),
            ("2026-11-07-d.toml".to_owned(), one("s: d", "2026-11-07")),
        ];
        let entries = parse_flow_changes(&files).unwrap();
        let subjects = |c: &[FlowChange]| c.iter().map(|x| x.subject.clone()).collect::<Vec<_>>();
        // Without git: by day, then by file name.
        let c = resolve_flow_changes(entries.clone(), None).unwrap();
        assert_eq!(subjects(&c), ["s: d", "s: a", "s: b", "s: c"]);
        // With git the log lists the newest first: `b` is older than `a`.
        let h = hist(&[
            ("c".repeat(40).as_str(), "s: c"),
            ("a".repeat(40).as_str(), "s: a"),
            ("b".repeat(40).as_str(), "s: b"),
            ("d".repeat(40).as_str(), "s: d"),
        ]);
        let c = resolve_flow_changes(entries, Some(&h)).unwrap();
        assert_eq!(subjects(&c), ["s: d", "s: b", "s: a", "s: c"]);
    }

    #[test]
    fn a_change_is_found_by_its_subject_and_the_hash_is_a_cache() {
        let entries = flow();
        // After a cherry-pick the cached hash is gone; the subject finds the new one.
        let h = hist(&[
            ("a".repeat(40).as_str(), "fix(bench): keep the buffers"),
            ("b".repeat(40).as_str(), "fix(route): guide layer costs"),
        ]);
        let c = resolve_flow_changes(entries.clone(), Some(&h)).unwrap();
        assert_eq!(c[0].commit, "a".repeat(40));
        assert_eq!(c[1].commit, "b".repeat(40));
        assert!(c.iter().all(|x| x.known));
        // A cached hash that the history has with the subject picks among equal subjects.
        let h = hist(&[
            ("1".repeat(40).as_str(), "fix(bench): keep the buffers"),
            ("c".repeat(40).as_str(), "fix(bench): keep the buffers"),
            ("b".repeat(40).as_str(), "fix(route): guide layer costs"),
        ]);
        let c = resolve_flow_changes(entries.clone(), Some(&h)).unwrap();
        assert_eq!(c[0].commit, "1".repeat(40));
        // Without the cache two commits with the subject are an error.
        let two = hist(&[
            ("b".repeat(40).as_str(), "fix(route): guide layer costs"),
            ("d".repeat(40).as_str(), "fix(route): guide layer costs"),
            ("a".repeat(40).as_str(), "fix(bench): keep the buffers"),
        ]);
        let e = resolve_flow_changes(entries.clone(), Some(&two)).unwrap_err();
        assert!(
            e.to_string()
                .contains("bench/flow-changes/2026-11-08-guide-costs.toml: 2 commits have the subject `fix(route): guide layer costs`"),
            "{e}"
        );
        // A subject that no commit has fails, so a stale entry cannot mark nothing.
        let none = hist(&[("a".repeat(40).as_str(), "fix(bench): keep the buffers")]);
        let e = resolve_flow_changes(entries.clone(), Some(&none)).unwrap_err();
        assert!(
            e.to_string().contains("bench/flow-changes/2026-11-08-guide-costs.toml: no commit in the history of HEAD has the subject `fix(route): guide layer costs`"),
            "{e}"
        );
        // Without git every change is unknown, with the cache as its hash.
        let c = resolve_flow_changes(entries, None).unwrap();
        assert!(c.iter().all(|x| !x.known));
        assert_eq!(c[0].commit, "1".repeat(40));
        assert_eq!(c[1].commit, "");
    }

    #[test]
    fn the_repository_files_of_flow_changes_are_valid_and_found_in_this_history() {
        let root = crate::workspace_root();
        let c = parse_flow_changes(&read_flow_change_files(&root).unwrap()).unwrap();
        // The entries the folder was seeded with stay.
        assert!(c.len() >= 8, "{c:?}");
        let h = history_of_head(&root).expect("git lists the history");
        let found = resolve_flow_changes(c, Some(&h)).unwrap();
        assert!(found.iter().all(|x| x.known && full_hash(&x.commit)));
    }

    #[test]
    fn a_run_lists_the_known_changes_its_commit_contains() {
        let files = [
            pnr_at("20261107T010000Z", "aaaa", false, 1),
            pnr_at("20261108T010000Z", "bbbb", false, 2),
        ];
        let mut out = build(&files, &|_| Some(true), None).unwrap();
        let h = hist(&[
            ("1".repeat(40).as_str(), "fix(bench): keep the buffers"),
            ("2".repeat(40).as_str(), "fix(route): guide layer costs"),
        ]);
        let mut changes = resolve_flow_changes(flow(), Some(&h)).unwrap();
        changes.push(FlowChange {
            subject: "unknown".to_owned(),
            commit: "3".repeat(40),
            date: "2026-11-09".to_owned(),
            text: "Found by no git.".to_owned(),
            stages: vec!["placement".to_owned()],
            known: false,
        });
        // The first run holds the first change, the second both; the third change is unknown.
        let contains = |_: &str, run: &str| run.starts_with('b') || run.starts_with('a');
        let first = |change: &str, run: &str| {
            change.starts_with('1') || (contains(change, run) && run.starts_with('b'))
        };
        add_flow_changes(&mut out, changes, &first);
        let v = serde_json::to_value(&out).unwrap();
        let runs = v["suites"]["corpus"]["targets"]["sc-pnr-sky130"]["runs"]
            .as_array()
            .unwrap();
        assert_eq!(runs[0]["flow_changes"], json!([0]));
        assert_eq!(runs[1]["flow_changes"], json!([0, 1]));
        assert_eq!(v["flow_changes"][2]["known"], json!(false));
        assert_eq!(v["flow_changes"][0]["known"], json!(true));
        assert_eq!(
            v["flow_changes"][1]["subject"],
            json!("fix(route): guide layer costs")
        );
        assert_eq!(v["flow_changes"][1]["stages"], json!(["routing"]));
    }

    // The CPU model names the host: runs compare by their hardware (`Machine::host_key`).
    fn machine(host: &str) -> Value {
        json!({"host_id": host, "cpu_model": format!("cpu {host}"), "cores": 16, "mem_total_mib": 1024,
               "kernel": "6.12"})
    }

    fn path(target: &str, stamp: &str) -> PathBuf {
        PathBuf::from(format!("corpus/{target}/{stamp}-{target}.json"))
    }

    /// A place-and-route file of one run: the row `a` with `cells` cells.
    fn pnr_at(stamp: &str, commit: &str, dirty: bool, cells: u64) -> (PathBuf, String) {
        let mut row = pnr_row_json("a", None);
        row["cells"] = json!(cells);
        (
            path("sc-pnr-sky130", stamp),
            pnr_file_of(stamp, commit, dirty, "hostA", &[row]),
        )
    }

    #[allow(
        clippy::unnecessary_wraps,
        reason = "the signature of the `build` argument"
    )]
    fn main_commits(c: &str) -> Option<bool> {
        Some(c.starts_with("main"))
    }

    fn render(files: &[(PathBuf, String)]) -> Value {
        let out = build(files, &main_commits, None).unwrap();
        serde_json::to_value(&out).unwrap()
    }

    /// Each nightly run gets a fresh VM: a new machine id on the same hardware is the same host,
    /// so the target follows both runs.
    #[test]
    fn runs_on_fresh_machines_of_the_same_hardware_are_one_host() {
        let (p1, first) = pnr_at("20261101T000000Z", "main1", false, 1);
        let (p2, second) = pnr_at("20261102T000000Z", "main2", false, 1);
        let second = second.replace("\"host_id\": \"hostA\"", "\"host_id\": \"other\"");
        assert!(second.contains("\"other\""), "the machine id is replaced");
        let out = render(&[(p1, first), (p2, second)]);
        let t = &out["suites"]["corpus"]["targets"]["sc-pnr-sky130"];
        let key = crate::pulp::results::Machine {
            host_id: "x".into(),
            cpu_model: "cpu hostA".into(),
            cores: 16,
            mem_total_mib: 1024,
            kernel: "6.12".into(),
        }
        .host_key();
        assert_eq!(t["host_id"], json!(key));
        assert_eq!(t["runs"][0]["host_id"], json!(key));
        assert_eq!(t["runs"][1]["host_id"], json!(key));
    }

    #[test]
    fn runs_are_ordered_by_stamp_and_flagged() {
        let files = vec![
            pnr_at("20261102T000000Z", "main3", false, 100),
            pnr_at("20261030T000000Z", "dirtyc", true, 100),
            pnr_at("20261031T000000Z", "other", false, 100),
            pnr_at("20261101T000000Z", "main2", false, 100),
        ];
        let v = render(&files);
        let t = &v["suites"]["corpus"]["targets"];
        let runs = t["sc-pnr-sky130"]["runs"].as_array().unwrap();
        let ids: Vec<&str> = runs.iter().map(|r| r["id"].as_str().unwrap()).collect();
        assert_eq!(
            ids,
            [
                "20261030T000000Z-sc-pnr-sky130",
                "20261031T000000Z-sc-pnr-sky130",
                "20261101T000000Z-sc-pnr-sky130",
                "20261102T000000Z-sc-pnr-sky130",
            ]
        );
        assert_eq!(runs[0]["date"], "2026-10-30T00:00:00Z");
        assert_eq!(runs[0]["marks"], json!(["off_main", "dirty"]));
        assert_eq!(runs[1]["marks"], json!(["off_main"]));
        assert_eq!(runs[2]["marks"], json!([]));
        assert_eq!(runs[2]["on_main"], true);
        assert_eq!(runs[2]["load"], 0.5);
        assert_eq!(runs[2]["cores"], 16);
        // No equivalence check ran: the row has no verdict and no mark.
        assert_eq!(runs[2]["rows"][0]["marks"], json!([]));
        assert!(runs[2]["rows"][0].get("equiv").is_none());
        // Only the clean main runs are compared.
        assert_eq!(
            t["sc-pnr-sky130"]["changed"]["from"],
            "20261101T000000Z-sc-pnr-sky130"
        );
        assert_eq!(
            t["sc-pnr-sky130"]["changed"]["to"],
            "20261102T000000Z-sc-pnr-sky130"
        );
    }

    fn pnr_row_json(id: &str, failed: Option<(&str, &str)>) -> Value {
        let run = json!({"threads": 4, "steps": [], "wall_s": 79.8, "cpu_s": 46.5,
            "max_rss_mib": 152, "sampled_peak_mib": 160});
        let cts = json!({"trees": 2, "sinks": 2050, "levels": 13, "latency_min_ps": 997.5,
            "latency_max_ps": 1508.25, "skew_ps": 446.5, "buffers": 230,
            "buffer_area_um2": 3512.0, "wire_dbu": 26_639_338});
        let route = json!({"overflow_um": 12.5, "overflow_gcell_layers": 7,
            "peak_utilisation": 1.25, "grid_wirelength_um": 1000.5,
            "run_wirelength_um": 1200.0, "vias": 345, "iterations": 3, "kept_iteration": 3,
            "stop": "bound", "wall_s": 4.5, "cpu_s": 20.0, "max_rss_mib": 310});
        json!({
            "design_id": id, "cells_estimate": 20_000,
            "status": if failed.is_some() { "error" } else { "ok" },
            "failed_step": failed.map(|f| f.0), "first_error": failed.map(|f| f.1),
            "error_code": failed.map(|_| "CTR0202"),
            "cells": if failed.is_some() { Value::Null } else { json!(17_375) },
            "hpwl_dbu": 449_145_300.0, "overflow": 0.099,
            "hpwl_after_repair_dbu": if failed.is_some() { Value::Null } else { json!(450_000_000.0) },
            "hpwl_after_cts_dbu": if failed.is_some() { Value::Null } else { json!(510_831_120.0) },
            "cts": if failed.is_some() { Value::Null } else { cts },
            "route": if failed.is_some() { Value::Null } else { route },
            "runs": [run], "kept_step": "detailed",
            "loadavg_start": "0.5 0.5 0.5", "loadavg_end": "0.5 0.5 0.5", "log_dir": "out/x"
        })
    }

    fn pnr_file(stamp: &str, rows: &[Value]) -> String {
        pnr_file_of(stamp, "main", false, "hostA", rows)
    }

    fn pnr_file_of(stamp: &str, commit: &str, dirty: bool, host: &str, rows: &[Value]) -> String {
        let target = "sc-pnr-sky130";
        serde_json::to_string_pretty(&json!({
            "schema_version": 1, "sweep_id": format!("{stamp}-{target}"), "target_id": target,
            "corpus_version": "v", "corpus_commit": "c", "corpus_path": "/p",
            "siliconcraft_commit": commit, "siliconcraft_dirty": dirty,
            "flake_lock_sha256": "f", "tool_version": "w", "library": "l", "dont_use": [],
            "cpu_limit_s": 2200, "wall_limit_s": 8800, "mem_cap_mib": 1024, "threads": 4,
            "machine": machine(host), "rows": rows, "skipped": []
        }))
        .unwrap()
    }

    #[test]
    fn a_pnr_sweep_is_read_with_its_own_type_and_columns() {
        let f = (
            path("sc-pnr-sky130", "20261106T000000Z"),
            pnr_file(
                "20261106T000000Z",
                &[
                    pnr_row_json("ibex.minimal", None),
                    pnr_row_json("serial_link.default", Some(("cts", "clock inverted"))),
                ],
            ),
        );
        let v = render(&[f]);
        let t = &v["suites"]["corpus"]["targets"]["sc-pnr-sky130"];
        assert_eq!(t["kind"], "pnr");
        let rows = &t["runs"][0]["rows"];
        let r = &rows[0];
        assert_eq!(r["status"], "ok");
        assert_eq!(r["cells"], 17_375);
        assert_eq!(r["hpwl_dbu"], 449_145_300.0);
        assert_eq!(r["hpwl_after_repair_dbu"], 450_000_000.0);
        assert_eq!(r["hpwl_after_cts_dbu"], 510_831_120.0);
        assert_eq!(r["cts_skew_ps"], 446.5);
        assert_eq!(r["cts_latency_min_ps"], 997.5);
        assert_eq!(r["cts_latency_max_ps"], 1508.25);
        assert_eq!(r["cts_buffers"], 230);
        assert_eq!(r["cts_buffer_area_um2"], 3512.0);
        assert_eq!(r["cts_wire_dbu"], 26_639_338);
        assert_eq!(r["route_overflow_um"], 12.5);
        assert_eq!(r["route_overflow_gcell_layers"], 7);
        assert_eq!(r["route_peak_utilisation"], 1.25);
        assert_eq!(r["route_grid_wirelength_um"], 1000.5);
        assert_eq!(r["route_run_wirelength_um"], 1200.0);
        assert_eq!(r["route_vias"], 345);
        assert_eq!(r["route_iterations"], 3);
        assert_eq!(r["route_wall_s"], 4.5);
        assert_eq!(r["route_max_rss_mib"], 310);
        assert_eq!(r["wall_s"], 79.8);
        assert_eq!(r["cpu_s"], 46.5);
        assert_eq!(r["max_rss_mib"], 152);
        // A design that failed at the clock tree keeps what it measured and shows the step and
        // the code; the CTS columns are absent, not zero.
        let f = &rows[1];
        assert_eq!(f["status"], "error");
        assert_eq!(f["failed_step"], "cts");
        assert_eq!(f["error_code"], "CTR0202");
        assert_eq!(f["hpwl_dbu"], 449_145_300.0);
        for k in [
            "cells",
            "hpwl_after_repair_dbu",
            "hpwl_after_cts_dbu",
            "cts_skew_ps",
            "cts_buffers",
            "cts_wire_dbu",
            "route_overflow_um",
            "route_vias",
            "route_wall_s",
            "route_max_rss_mib",
        ] {
            assert!(f.get(k).is_none(), "{k}");
        }
    }

    #[test]
    fn only_a_place_and_route_target_is_a_corpus_result() {
        let p = path("sc-pnr-sky130", "20261106T000000Z");
        let text = pnr_file("20261106T000000Z", &[pnr_row_json("a", None)]);
        assert_eq!(parse_file(&p, &text).unwrap().kind, "pnr");
        let other = path("sc-synth-sky130", "20261106T000000Z");
        let text = text.replace("sc-pnr-sky130", "sc-synth-sky130");
        let e = parse_file(&other, &text).err().unwrap();
        assert_eq!(
            format!("{e:#}"),
            "the target sc-synth-sky130 is not a place-and-route sweep"
        );
    }

    fn equiv_row_json(status: &str) -> Value {
        json!({"status": status, "outputs": 1, "proved": u64::from(status == "equivalent"),
            "different": u64::from(status == "different"), "vacuous": 0, "undecided": 0,
            "refusals": 0, "internal_errors": 0})
    }

    #[test]
    fn a_proved_row_is_not_marked_and_an_unproved_one_is() {
        let rows: Vec<Value> = [("a", "equivalent"), ("b", "different")]
            .iter()
            .map(|(id, status)| {
                let mut row = pnr_row_json(id, None);
                row["equiv"] = equiv_row_json(status);
                row
            })
            .collect();
        let f = (
            path("sc-pnr-sky130", "20261102T000000Z"),
            pnr_file("20261102T000000Z", &rows),
        );
        let v = render(&[f]);
        let rows = &v["suites"]["corpus"]["targets"]["sc-pnr-sky130"]["runs"][0]["rows"];
        assert_eq!(rows[0]["marks"], json!([]));
        assert_eq!(rows[0]["equiv"], "equivalent");
        assert_eq!(rows[1]["marks"], json!([MARK_NOT_PROVED]));
        assert_eq!(rows[1]["equiv"], "different");
    }

    #[test]
    fn output_is_deterministic_and_input_order_free() {
        let a = vec![
            pnr_at("20261101T000000Z", "main2", false, 100),
            pnr_at("20261102T000000Z", "main3", false, 101),
        ];
        let mut b = a.clone();
        b.reverse();
        let ta = serde_json::to_string_pretty(&build(&a, &main_commits, None).unwrap()).unwrap();
        let tb = serde_json::to_string_pretty(&build(&b, &main_commits, None).unwrap()).unwrap();
        assert_eq!(ta, tb);
    }

    #[test]
    fn git_unavailable_is_stated_and_flags_are_left_out() {
        let files = vec![pnr_at("20261102T000000Z", "main3", false, 100)];
        let out = build(&files, &|_| None, Some("git is not available".into())).unwrap();
        let v = serde_json::to_value(&out).unwrap();
        assert_eq!(v["git"]["available"], false);
        assert_eq!(v["git"]["note"], "git is not available");
        let r = &v["suites"]["corpus"]["targets"]["sc-pnr-sky130"]["runs"][0];
        assert!(r.get("on_main").is_none());
        assert_eq!(r["marks"], json!([]));
    }

    #[test]
    fn a_broken_file_is_an_error_naming_the_file() {
        let good = pnr_at("20261101T000000Z", "main2", false, 100);
        let bad = (
            path("sc-pnr-sky130", "20261102T000000Z"),
            "{\"x\": 1}".to_owned(),
        );
        let e = build(&[good.clone(), bad], &main_commits, None).unwrap_err();
        let msg = format!("{e:#}");
        assert!(
            msg.contains("bench/results/corpus/sc-pnr-sky130/20261102T000000Z-sc-pnr-sky130.json"),
            "{msg}"
        );
        // A name that does not match the content, and a newer schema version.
        let moved = (path("sc-pnr-sky130", "20261103T000000Z"), good.1.clone());
        let msg = format!("{:#}", build(&[moved], &main_commits, None).unwrap_err());
        assert!(msg.contains("differs from its name"), "{msg}");
        let newer = (
            path("sc-pnr-sky130", "20261029T000000Z"),
            pnr_file("20261029T000000Z", &[])
                .replace("\"schema_version\": 1", "\"schema_version\": 99"),
        );
        let msg = format!("{:#}", build(&[newer], &main_commits, None).unwrap_err());
        assert!(msg.contains("schema version 99"), "{msg}");
    }

    #[test]
    fn the_files_of_a_directory_are_read_and_a_stray_file_is_an_error() {
        let tmp = tempfile::tempdir().unwrap();
        let (rel, text) = pnr_at("20261102T000000Z", "main3", false, 100);
        let full = tmp.path().join(RESULTS_ROOT).join(&rel);
        std::fs::create_dir_all(full.parent().unwrap()).unwrap();
        std::fs::write(&full, text).unwrap();
        let files = read_dir(&tmp.path().join(RESULTS_ROOT), &Loader::new(tmp.path())).unwrap();
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].0, rel);
        std::fs::write(tmp.path().join(RESULTS_ROOT).join("notes.txt"), "x").unwrap();
        let files = read_dir(&tmp.path().join(RESULTS_ROOT), &Loader::new(tmp.path())).unwrap();
        let msg = format!("{:#}", build(&files, &main_commits, None).unwrap_err());
        assert!(msg.contains("notes.txt"), "{msg}");
        // No directory: no runs.
        assert_eq!(
            read_dir(&tmp.path().join("none"), &Loader::new(tmp.path()))
                .unwrap()
                .len(),
            0
        );
    }

    fn run(load: f64, cores: u64, rows: Vec<Row>) -> Run {
        Run {
            id: "r".into(),
            load: Some(load),
            cores,
            rows,
            ..Run::default()
        }
    }

    fn row(id: &str, status: &str, cpu: Option<f64>) -> Row {
        Row {
            design_id: id.into(),
            status: status.into(),
            cpu_s: cpu,
            ..Row::default()
        }
    }

    fn no_changes(c: &[Change]) {
        assert_eq!(kinds(c), Vec::new());
    }

    fn kinds(c: &[Change]) -> Vec<(&str, ChangeKind)> {
        c.iter()
            .map(|c| (c.design_id.as_str(), c.kind.clone()))
            .collect()
    }

    #[test]
    fn status_changes_are_listed() {
        let a = run(0.1, 16, vec![row("a", "ok", None), row("b", "error", None)]);
        let b = run(
            0.1,
            16,
            vec![
                row("a", "crash", None),
                row("b", "ok", None),
                row("new", "ok", None),
            ],
        );
        let c = changes(&a, &b);
        assert_eq!(
            kinds(&c),
            [("a", ChangeKind::NewlyFailing), ("b", ChangeKind::NewlyOk)]
        );
        assert_eq!(c[0].from_status.as_deref(), Some("ok"));
        assert_eq!(c[0].to_status.as_deref(), Some("crash"));
        // Failing in both: no change even when the failure differs.
        let a = run(0.1, 16, vec![row("a", "error", None)]);
        let b = run(0.1, 16, vec![row("a", "timeout", None)]);
        no_changes(&changes(&a, &b));
    }

    #[test]
    fn cpu_counts_only_when_both_runs_started_quiet() {
        let r = |load: f64, cpu: f64| run(load, 16, vec![row("a", "ok", Some(cpu))]);
        // 3.9 / 16 is below 0.25, 4.0 / 16 is not.
        assert_eq!(
            kinds(&changes(&r(3.9, 100.0), &r(3.9, 111.0))),
            [("a", ChangeKind::Cpu)]
        );
        no_changes(&changes(&r(3.9, 100.0), &r(3.9, 109.0)));
        no_changes(&changes(&r(3.9, 100.0), &r(4.0, 150.0)));
        no_changes(&changes(&r(4.0, 100.0), &r(3.9, 150.0)));
        // Without a load there is no comparison.
        let mut x = r(0.0, 100.0);
        x.load = None;
        no_changes(&changes(&x, &r(0.0, 150.0)));
    }

    #[test]
    fn the_times_of_a_design_that_shared_the_machine_are_never_compared() {
        let shared = |cpu: f64, beside: u32| {
            let mut r = row("a", "ok", Some(cpu));
            r.beside = beside;
            run(0.1, 16, vec![r])
        };
        // 50 percent more CPU time: a change between two lone rows, none when either shared.
        assert_eq!(
            kinds(&changes(&shared(100.0, 0), &shared(150.0, 0))),
            [("a", ChangeKind::Cpu)]
        );
        no_changes(&changes(&shared(100.0, 0), &shared(150.0, 2)));
        no_changes(&changes(&shared(100.0, 2), &shared(150.0, 0)));
        no_changes(&changes(&shared(100.0, 2), &shared(150.0, 2)));
    }

    #[test]
    fn the_times_of_a_resumed_design_are_never_compared() {
        let resumed = |cpu: f64, resumed: bool| {
            let mut r = row("a", "ok", Some(cpu));
            r.resumed = resumed;
            run(0.1, 16, vec![r])
        };
        assert_eq!(
            kinds(&changes(&resumed(100.0, false), &resumed(150.0, false))),
            [("a", ChangeKind::Cpu)]
        );
        no_changes(&changes(&resumed(100.0, false), &resumed(150.0, true)));
        no_changes(&changes(&resumed(100.0, true), &resumed(150.0, false)));
    }

    #[test]
    fn the_changed_list_skips_dirty_off_main_and_other_host_runs() {
        let mk = |id: &str, dirty: bool, on_main: Option<bool>, host: &str, cpu: f64| Run {
            id: id.into(),
            dirty,
            on_main,
            host_id: host.into(),
            load: Some(0.0),
            cores: 16,
            rows: vec![row("a", "ok", Some(cpu))],
            ..Run::default()
        };
        let runs = vec![
            mk("r1", false, Some(true), "h", 100.0),
            mk("r2", true, Some(true), "h", 200.0),
            mk("r3", false, Some(false), "h", 300.0),
            mk("r4", false, Some(true), "other", 400.0),
            mk("r5", false, None, "h", 500.0),
            mk("r6", false, Some(true), "h", 150.0),
        ];
        let c = changed_list(&runs, "h");
        assert_eq!(c.from.as_deref(), Some("r1"));
        assert_eq!(c.to.as_deref(), Some("r6"));
        assert_eq!(kinds(&c.items), [("a", ChangeKind::Cpu)]);
        // Fewer than two comparable runs: nothing.
        let c = changed_list(&runs[..3], "h");
        assert!(c.from.is_none());
        assert_eq!(c.items.len(), 0);
    }

    #[test]
    fn record_needs_a_clean_tree_and_a_head_on_main() {
        assert!(check_record("", Some(true)).is_ok());
        let e = check_record(" M a.rs\n", Some(true))
            .unwrap_err()
            .to_string();
        assert!(e.contains("clean tree") && e.contains("M a.rs"), "{e}");
        let e = check_record("", Some(false)).unwrap_err().to_string();
        assert!(e.contains("reachable from origin/main"), "{e}");
        let e = check_record("", None).unwrap_err().to_string();
        assert!(e.contains("cannot tell"), "{e}");
    }

    #[test]
    fn a_checked_run_is_compared_by_its_verdict_only() {
        let eq_row = |id: &str, status: &str, equiv: &str, cpu: f64| Row {
            design_id: id.into(),
            status: status.into(),
            equiv: Some(equiv.into()),
            cpu_s: Some(cpu),
            ..Row::default()
        };
        let a = run(
            0.0,
            16,
            vec![
                eq_row("a", "ok", "equivalent", 100.0),
                eq_row("b", "equiv", "undecided", 0.0),
            ],
        );
        // The CPU time moved a lot, the verdict did not: no change for `a`.
        let b = run(
            0.0,
            16,
            vec![
                eq_row("a", "ok", "equivalent", 200.0),
                eq_row("b", "equiv", "different", 0.0),
            ],
        );
        let c = changes(&a, &b);
        assert_eq!(kinds(&c), [("b", ChangeKind::Equiv)]);
        assert_eq!(c[0].from_status.as_deref(), Some("undecided"));
        assert_eq!(c[0].to_status.as_deref(), Some("different"));
    }

    /// The same answers as `git merge-base --is-ancestor`, on a history with a merge and a branch
    /// that is not in it, with one listing for each run.
    #[test]
    fn the_history_of_a_run_is_listed_once_and_says_what_git_says() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let git = |args: &[&str]| {
            let out = Command::new("git")
                .arg("-C")
                .arg(root)
                .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
                .args(args)
                .output()
                .unwrap();
            assert!(out.status.success(), "{args:?}: {out:?}");
            String::from_utf8(out.stdout).unwrap().trim().to_owned()
        };
        git(&["init", "-q", "-b", "main"]);
        let commit = |name: &str| {
            git(&["commit", "-q", "--allow-empty", "-m", name]);
            git(&["rev-parse", "HEAD"])
        };
        let base = commit("base");
        git(&["checkout", "-q", "-b", "side"]);
        let side = commit("side");
        git(&["checkout", "-q", "main"]);
        let next = commit("next");
        git(&["merge", "-q", "--no-ff", "-m", "merge", "side"]);
        let merge = git(&["rev-parse", "HEAD"]);
        git(&["checkout", "-q", "-b", "other", &base]);
        let other = commit("other");
        let unknown = "0123456789012345678901234567890123456789".to_owned();
        let all = [base, side, next, merge, other, unknown];
        let listed = std::cell::Cell::new(0);
        let ancestry = Ancestry::new(|run: &str| {
            listed.set(listed.get() + 1);
            ancestors(root, run)
        });
        let mut held = 0;
        for run in &all {
            for change in &all {
                let want = git_code(root, &["merge-base", "--is-ancestor", change, run]) == Some(0);
                assert_eq!(ancestry.has(run, change), want, "{change} in {run}");
                held += u32::from(want);
            }
        }
        assert_eq!(held, 11);
        assert_eq!(listed.get(), all.len());
        assert!(ancestors(root, "--help").is_empty());
        assert!(ancestors(root, "main").is_empty());
    }

    #[test]
    fn only_a_full_hash_reaches_the_tool() {
        assert_eq!(reachable(Path::new("."), "--help"), Some(false));
        assert_eq!(reachable(Path::new("."), "abc"), Some(false));
    }

    #[test]
    fn the_recorded_results_build_in_any_file_order() {
        let dir = PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").unwrap())
            .join("..")
            .join(RESULTS_ROOT);
        let files = read_dir(&dir, &Loader::new(&crate::workspace_root())).unwrap();
        assert!(files.len() >= 21, "{}", files.len());
        let a = build(&files, &|_| Some(true), None).unwrap();
        let mut rev = files.clone();
        rev.reverse();
        let b = build(&rev, &|_| Some(true), None).unwrap();
        assert_eq!(
            serde_json::to_string(&a).unwrap(),
            serde_json::to_string(&b).unwrap()
        );
    }

    #[test]
    fn stamps_become_dates() {
        assert_eq!(
            stamp_date("20261028T182304Z").as_deref(),
            Some("2026-10-28T18:23:04Z")
        );
        assert_eq!(stamp_date("2026102T182304Zx"), None);
        assert_eq!(stamp_date("short"), None);
    }

    /// A run on a quiet host with one phase `global/solve` of one design at `wall_s`.
    fn with_phase(load: f64, wall_s: f64) -> Run {
        let mut r = row("a", "ok", None);
        r.phases = vec![StepPhase {
            step: "global".into(),
            path: "global/solve".into(),
            calls: 1,
            wall_s,
            cpu_s: wall_s,
            one_thread_s: None,
            measurement_gap: false,
        }];
        run(load, 16, vec![r])
    }

    fn phase_change(before: &[Run], to: &Run) -> Vec<Change> {
        let refs: Vec<&Run> = before.iter().collect();
        phase_changes(&refs, to)
    }

    #[test]
    fn a_slow_phase_is_a_change() {
        let before: Vec<Run> = [2.0, 2.0, 2.0]
            .iter()
            .map(|&w| with_phase(0.1, w))
            .collect();
        let c = phase_change(&before, &with_phase(0.1, 3.5));
        assert_eq!(
            kinds(&c),
            [(
                "a",
                ChangeKind::Phase {
                    step: "global".into(),
                    path: "global/solve".into()
                }
            )]
        );
        assert_eq!(
            (c[0].from, c[0].to, c[0].pct),
            (Some(2.0), Some(3.5), Some(75.0))
        );
        // 1.5 times the median is the limit: 2.9 s is below 3 s, 3.0 s is not above it.
        no_changes(&phase_change(&before, &with_phase(0.1, 2.9)));
        no_changes(&phase_change(&before, &with_phase(0.1, 3.0)));
        // The median, not the mean: one slow run before does not hide a slow one.
        let spiky: Vec<Run> = [2.0, 40.0, 2.0]
            .iter()
            .map(|&w| with_phase(0.1, w))
            .collect();
        assert_eq!(phase_change(&spiky, &with_phase(0.1, 3.5)).len(), 1);
    }

    #[test]
    fn a_short_phase_is_no_change() {
        let before: Vec<Run> = [0.5, 0.5, 0.5]
            .iter()
            .map(|&w| with_phase(0.1, w))
            .collect();
        no_changes(&phase_change(&before, &with_phase(0.1, 0.9)));
        // Over 1 s and over 1.5 times the median: a change.
        assert_eq!(phase_change(&before, &with_phase(0.1, 1.0)).len(), 1);
    }

    #[test]
    fn a_phase_change_needs_quiet_runs_and_a_median() {
        let before: Vec<Run> = [2.0, 2.0, 2.0]
            .iter()
            .map(|&w| with_phase(0.1, w))
            .collect();
        // A busy host (load 8 on 16 cores): no change.
        no_changes(&phase_change(&before, &with_phase(8.0, 3.5)));
        // Busy runs before do not count: two quiet ones are left, a median still exists.
        let mut mixed = before.clone();
        mixed.push(with_phase(8.0, 30.0));
        assert_eq!(phase_change(&mixed, &with_phase(0.1, 3.5)).len(), 1);
        // One earlier value is no median.
        no_changes(&phase_change(&before[..1], &with_phase(0.1, 3.5)));
        // Only the latest 7 runs count: eight slow runs before the seven fast ones are forgotten.
        let mut long: Vec<Run> = (0..8).map(|_| with_phase(0.1, 30.0)).collect();
        long.extend((0..7).map(|_| with_phase(0.1, 2.0)));
        assert_eq!(phase_change(&long, &with_phase(0.1, 3.5)).len(), 1);
    }

    #[test]
    fn the_phases_of_a_step_reach_the_row_and_the_changed_list() {
        let step = |wall_s: f64| synth::StepRow {
            step: "global".into(),
            status: results::Status::Ok,
            wall_s,
            cpu_s: wall_s,
            max_rss_mib: 0,
            sampled_peak_mib: 0,
            exit_code: Some(0),
            signal: None,
            first_error: None,
            loadavg: None,
            phases: vec![crate::pulp::phases::PhaseRow {
                path: "solve".into(),
                calls: 3,
                wall_s,
                cpu_s: 2.0 * wall_s,
                one_thread_s: Some(0.25),
            }],
            output_bytes: None,
        };
        let p = step_phases(&[step(1.5)], 0);
        let v = serde_json::to_value(&p).unwrap();
        assert_eq!(
            v,
            serde_json::json!([
                {
                    "step": "global", "path": "solve", "calls": 3,
                    "wall_s": 1.5, "cpu_s": 3.0, "one_thread_s": 0.25
                },
                // The step's CPU time (1.5 s) is below its phases' (3 s): clamped to 0.
                {
                    "step": "global", "path": "(other)", "calls": 1,
                    "wall_s": 0.0, "cpu_s": 0.0
                }
            ])
        );
        assert_eq!(step_phases(&[], 8), Vec::new());
    }

    #[test]
    fn an_other_row_above_the_threads_is_a_measurement_gap() {
        let step = |wall_s: f64, cpu_s: f64| synth::StepRow {
            step: "opt".into(),
            status: results::Status::Ok,
            wall_s,
            cpu_s,
            max_rss_mib: 0,
            sampled_peak_mib: 0,
            exit_code: Some(0),
            signal: None,
            first_error: None,
            loadavg: None,
            phases: vec![crate::pulp::phases::PhaseRow {
                path: "p".into(),
                calls: 1,
                wall_s: 9.0,
                cpu_s: 10.0,
                one_thread_s: None,
            }],
            output_bytes: None,
        };
        let other = |wall_s: f64, cpu_s: f64, threads: u32| {
            step_phases(&[step(wall_s, cpu_s)], threads)
                .into_iter()
                .find(|p| p.path == OTHER_PHASE)
                .unwrap()
        };
        // 1 s wall and 60 s CPU left over on 8 threads: 750 %.
        let o = other(10.0, 70.0, 8);
        assert!(o.measurement_gap, "{o:?}");
        let v = serde_json::to_value(&o).unwrap();
        assert_eq!(v["measurement_gap"], true);
        // Exactly the threads, and the tolerance of 5 %: no gap. Above the tolerance: gap.
        assert!(!other(10.0, 10.0 + 8.0, 8).measurement_gap);
        assert!(!other(10.0, 10.0 + 8.0 * 1.04, 8).measurement_gap);
        assert!(other(10.0, 10.0 + 8.0 * 1.06, 8).measurement_gap);
        // Threads not recorded: no judgement; a normal row has no field at all.
        assert!(!other(10.0, 70.0, 0).measurement_gap);
        let ok = serde_json::to_value(other(10.0, 12.0, 8)).unwrap();
        assert!(ok.get("measurement_gap").is_none(), "{ok}");
    }

    #[test]
    fn every_step_has_a_row_and_the_time_outside_its_phases_is_a_part() {
        let step =
            |name: &str, wall_s: f64, cpu_s: f64, phases: &[(&str, f64, f64)]| synth::StepRow {
                step: name.into(),
                status: results::Status::Ok,
                wall_s,
                cpu_s,
                max_rss_mib: 0,
                sampled_peak_mib: 0,
                exit_code: Some(0),
                signal: None,
                first_error: None,
                loadavg: None,
                phases: phases
                    .iter()
                    .map(|&(path, wall_s, cpu_s)| crate::pulp::phases::PhaseRow {
                        path: path.into(),
                        calls: 2,
                        wall_s,
                        cpu_s,
                        one_thread_s: None,
                    })
                    .collect(),
                output_bytes: None,
            };
        let rows: Vec<(String, String, f64, f64)> = step_phases(
            &[
                step("load", 0.5, 0.75, &[]),
                // The nested phase is inside its parent: only `trial` is taken off the step.
                step(
                    "buffer",
                    4.0,
                    8.0,
                    &[
                        ("trial", 2.0, 5.0),
                        ("trial/global", 1.5, 4.0),
                        ("build", 1.0, 1.0),
                    ],
                ),
            ],
            0,
        )
        .into_iter()
        .map(|p| (p.step, p.path, p.wall_s, p.cpu_s))
        .collect();
        let want = |s: &str, p: &str, w: f64, c: f64| (s.to_owned(), p.to_owned(), w, c);
        assert_eq!(
            rows,
            [
                want("load", "load", 0.5, 0.75),
                want("buffer", "trial", 2.0, 5.0),
                want("buffer", "trial/global", 1.5, 4.0),
                want("buffer", "build", 1.0, 1.0),
                want("buffer", "(other)", 1.0, 2.0),
            ]
        );
    }

    #[test]
    fn the_changed_list_has_the_slow_phases_of_its_last_run() {
        let mut runs: Vec<Run> = [2.0, 2.0, 2.0, 3.5]
            .iter()
            .enumerate()
            .map(|(i, &w)| {
                let mut r = with_phase(0.1, w);
                r.id = format!("r{i}");
                r.on_main = Some(true);
                r.host_id = "h".into();
                r
            })
            .collect();
        let c = changed_list(&runs, "h");
        assert_eq!(c.to.as_deref(), Some("r3"));
        assert_eq!(c.items.len(), 1);
        assert_eq!(
            c.items[0].kind,
            ChangeKind::Phase {
                step: "global".into(),
                path: "global/solve".into()
            }
        );
        let v = serde_json::to_value(&c.items[0]).unwrap();
        assert_eq!(v["kind"], "phase");
        assert_eq!(v["path"], "global/solve");
        // A run off main is not part of the history.
        runs[3].on_main = Some(false);
        runs.push({
            let mut r = with_phase(0.1, 2.0);
            r.id = "r4".into();
            r.on_main = Some(true);
            r.host_id = "h".into();
            r
        });
        no_changes(&changed_list(&runs, "h").items);
    }

    const WNS: &str = "timing_legal.end.setup_wns_ps";

    fn wns_registry() -> Registry {
        Registry::parse(&format!(
            r#"
[[metric]]
key = "{WNS}"
stage = "placement"
label = "Setup WNS"
unit = "ps"
digits = 1
better = "higher"
change = {{ abs = 50 }}

[[metric]]
key = "cost.global.cpu_s"
stage = "placement"
label = "CPU time"
unit = "s"
digits = 2
better = "lower"
change = {{ pct = 10 }}
host_bound = true
"#
        ))
        .unwrap()
    }

    fn with_metrics(load: f64, m: &[(&str, f64)]) -> Run {
        let mut r = row("a", "ok", None);
        r.metrics = m.iter().map(|(k, v)| ((*k).to_owned(), *v)).collect();
        run(load, 16, vec![r])
    }

    #[test]
    fn a_worse_wns_is_a_change() {
        let reg = wns_registry();
        let from = with_metrics(0.1, &[(WNS, -100.0)]);
        let c = super::changes(&from, &with_metrics(0.1, &[(WNS, -160.0)]), &reg);
        assert_eq!(
            kinds(&c),
            [(
                "a",
                ChangeKind::Metric {
                    key: WNS.to_owned()
                }
            )]
        );
        assert_eq!(
            (c[0].from, c[0].to, c[0].pct),
            (Some(-100.0), Some(-160.0), Some(-60.0))
        );
        // Inside the limit, and better: no change.
        no_changes(&super::changes(
            &from,
            &with_metrics(0.1, &[(WNS, -120.0)]),
            &reg,
        ));
        no_changes(&super::changes(
            &from,
            &with_metrics(0.1, &[(WNS, -10.0)]),
            &reg,
        ));
        // Exactly at the limit is not beyond it.
        no_changes(&super::changes(
            &from,
            &with_metrics(0.1, &[(WNS, -150.0)]),
            &reg,
        ));
        // A key the registry does not know, or only one run has, is not compared.
        no_changes(&super::changes(
            &from,
            &with_metrics(0.1, &[("other", -1e9)]),
            &reg,
        ));
        no_changes(&super::changes(&from, &with_metrics(0.1, &[]), &reg));
    }

    #[test]
    fn a_metric_change_is_written_with_its_key() {
        let reg = wns_registry();
        let c = super::changes(
            &with_metrics(0.1, &[(WNS, -100.0)]),
            &with_metrics(0.1, &[(WNS, -160.0)]),
            &reg,
        );
        assert_eq!(
            serde_json::to_value(&c[0]).unwrap(),
            json!({"design_id": "a", "kind": "metric", "key": WNS,
                "from": -100.0, "to": -160.0, "pct": -60.0})
        );
        // The other kinds keep their plain `kind`.
        let a = serde_json::to_value(Change {
            design_id: "b".into(),
            kind: ChangeKind::Cpu,
            from_status: None,
            to_status: None,
            from: None,
            to: None,
            pct: None,
        })
        .unwrap();
        assert_eq!(a, json!({"design_id": "b", "kind": "cpu"}));
    }

    #[test]
    fn a_host_bound_metric_is_compared_on_a_quiet_host_only() {
        let reg = wns_registry();
        let k = "cost.global.cpu_s";
        let quiet = super::changes(
            &with_metrics(0.1, &[(k, 10.0)]),
            &with_metrics(0.1, &[(k, 11.5)]),
            &reg,
        );
        assert_eq!(
            kinds(&quiet),
            [("a", ChangeKind::Metric { key: k.to_owned() })]
        );
        no_changes(&super::changes(
            &with_metrics(0.1, &[(k, 10.0)]),
            &with_metrics(8.0, &[(k, 11.5)]),
            &reg,
        ));
        no_changes(&super::changes(
            &with_metrics(0.1, &[(k, 10.0)]),
            &with_metrics(0.1, &[(k, 10.9)]),
            &reg,
        ));
    }

    fn droute_registry() -> Registry {
        Registry::parse(
            r#"
[[metric]]
key = "droute.violations"
stage = "routing"
label = "V"
unit = ""
digits = 0
better = "lower"
change = { pct = 5 }

[[metric]]
key = "droute.rules"
ignore = true

[[metric]]
key = "cost.droute.wall_s"
stage = "routing"
label = "W"
unit = "s"
digits = 1
better = "lower"
change = { pct = 10 }

[[metric]]
key = "cost.droute.efficiency"
stage = "routing"
label = "E"
unit = ""
digits = 2
better = "higher"
change = { abs = 0.05 }

[[metric]]
key = "cost.droute.speedup"
stage = "routing"
label = "S"
unit = ""
digits = 2
better = "higher"
change = { abs = 0.05 }

[[metric]]
key = "cost.droute.cpu_s"
ignore = true

[[metric]]
key = "cost.droute.max_rss_mib"
ignore = true
"#,
        )
        .unwrap()
    }

    /// A row with the output of the step droute and the cost of it at 1 and at 4 threads.
    fn droute_row() -> Value {
        let step = |wall: f64, cpu: f64| {
            json!({"step": "droute", "status": "ok", "wall_s": wall, "cpu_s": cpu,
                "max_rss_mib": 5, "sampled_peak_mib": 6, "exit_code": 0, "signal": null,
                "first_error": null})
        };
        let mut row = pnr_row_json("ibex.minimal", None);
        row["outputs"] = json!({"droute": {"violations": 20949, "rules": [{"count": 1}]}});
        row["runs"] = json!([
            {"threads": 1, "steps": [step(40.0, 40.0)], "wall_s": 40.0, "cpu_s": 40.0,
                "max_rss_mib": 5, "sampled_peak_mib": 6},
            {"threads": 4, "steps": [step(10.0, 30.0)], "wall_s": 10.0, "cpu_s": 30.0,
                "max_rss_mib": 5, "sampled_peak_mib": 6},
        ]);
        row
    }

    #[test]
    fn a_pnr_row_carries_the_numbers_of_its_steps() {
        let reg = droute_registry();
        let row = droute_row();
        let file = (
            path("sc-pnr-sky130", "20261106T000000Z"),
            pnr_file("20261106T000000Z", &[row]),
        );
        let out = super::build(std::slice::from_ref(&file), &main_commits, None, &reg).unwrap();
        let v = serde_json::to_value(&out).unwrap();
        let r = &v["suites"]["corpus"]["targets"]["sc-pnr-sky130"]["runs"][0]["rows"][0];
        assert_eq!(
            r["metrics"],
            json!({"droute.violations": 20949.0, "cost.droute.wall_s": 10.0,
                "cost.droute.efficiency": 0.75, "cost.droute.speedup": 4.0})
        );
        // The registry goes into the output in file order, without the ignored entries.
        let keys: Vec<&str> = v["metrics"]
            .as_array()
            .unwrap()
            .iter()
            .map(|m| m["key"].as_str().unwrap())
            .collect();
        assert_eq!(
            keys,
            [
                "droute.violations",
                "cost.droute.wall_s",
                "cost.droute.efficiency",
                "cost.droute.speedup"
            ]
        );
        assert_eq!(v["metrics"][0]["change"], json!({"pct": 5.0}));
    }

    #[test]
    fn a_leaf_with_no_entry_fails_the_generation_with_its_file_and_row() {
        let reg = droute_registry();
        let mut row = droute_row();
        // A leaf with no entry fails the generation and names the file and the row.
        row["outputs"]["droute"]["colours"] = json!(5);
        let bad = (
            path("sc-pnr-sky130", "20261106T000000Z"),
            pnr_file("20261106T000000Z", &[row]),
        );
        let e = format!(
            "{:#}",
            super::build(&[bad], &main_commits, None, &reg).unwrap_err()
        );
        assert_eq!(
            e,
            "bench/results/corpus/sc-pnr-sky130/20261106T000000Z-sc-pnr-sky130.json: \
             the row ibex.minimal: the output leaf droute.colours of step droute \
             has no entry in bench/metrics.toml"
        );
    }

    #[test]
    fn old_pnr_files_draw_without_new_columns() {
        let root = crate::workspace_root();
        let rel = "corpus/sc-pnr-sky130/20261107T010736Z-sc-pnr-sky130.json";
        let dir = root
            .join(RESULTS_ROOT)
            .join(Path::new(rel).parent().unwrap());
        let name = Path::new(rel).file_name().unwrap().to_string_lossy();
        let run = result_store::list(&dir)
            .unwrap()
            .into_iter()
            .find(|r| r.name() == name)
            .unwrap();
        let text = Loader::new(&root).text(&run).unwrap();
        let reg = Registry::load(&root).unwrap();
        let p = super::parse_file(Path::new(rel), &text, &reg).unwrap();
        assert_eq!(p.kind, "pnr");
        assert!(p.run.rows.len() >= 3);
        for r in &p.run.rows {
            // The file has no step outputs: only the cost of the steps it ran.
            assert!(
                r.metrics.keys().all(|k| k.starts_with("cost.")),
                "{:?}",
                r.metrics
            );
            assert!(
                r.metrics.contains_key("cost.global.wall_s") || r.status != "ok",
                "{}",
                r.design_id
            );
            for later in [
                "droute",
                "timing_gp",
                "timing_hold",
                "repair_last",
                "groute",
            ] {
                assert!(
                    !r.metrics
                        .keys()
                        .any(|k| k.starts_with(&format!("cost.{later}."))),
                    "{later}"
                );
            }
        }
    }

    /// A row whose last run has `steps` (name, wall, CPU, peak memory), finished or failed at `failed`.
    fn staged_row(id: &str, steps: &[(&str, f64, f64, u64)], failed: Option<&str>) -> Value {
        let step = |n: &str, w: f64, c: f64, m: u64| {
            json!({"step": n, "status": "ok", "wall_s": w, "cpu_s": c, "max_rss_mib": m,
                "sampled_peak_mib": m, "exit_code": 0, "signal": null, "first_error": null})
        };
        let list: Vec<Value> = steps.iter().map(|&(n, w, c, m)| step(n, w, c, m)).collect();
        let mut row = pnr_row_json(id, failed.map(|f| (f, "stopped")));
        row["runs"] = json!([{"threads": 4, "steps": list, "wall_s": 99.0, "cpu_s": 99.0,
            "max_rss_mib": 9, "sampled_peak_mib": 9}]);
        row
    }

    fn staged_rows() -> Vec<Value> {
        let all = [
            ("load", 1.0, 1.0, 10),
            ("read", 2.0, 2.0, 20),
            ("elaborate", 3.0, 4.0, 30),
            ("constraints", 0.5, 0.5, 15),
            ("lower", 4.0, 8.0, 40),
            ("map", 5.0, 10.0, 50),
            ("verilog", 1.0, 1.0, 35),
            ("flatten", 0.25, 0.25, 12),
            ("floorplan", 1.0, 1.0, 60),
            ("global", 6.0, 12.0, 70),
            ("cts", 2.0, 4.0, 80),
            ("droute", 20.0, 80.0, 90),
        ];
        vec![
            // A complete run.
            staged_row("complete", &all, None),
            // Failed in the map: nothing after it ran.
            staged_row("map_failed", &all[..6], Some("map")),
            // Failed in the detailed route: elaboration and synthesis are good.
            staged_row("route_failed", &all, Some("droute")),
            // An old run: no steps recorded, so no cost to sum.
            staged_row("old", &[], None),
        ]
    }

    #[test]
    fn the_steps_of_a_stage_are_on_its_page_only_and_the_stages_add_up_to_the_flow() {
        let file = (
            path("sc-pnr-sky130", "20261106T000000Z"),
            pnr_file("20261106T000000Z", &staged_rows()),
        );
        let out = render(&[file]);
        let rows = &out["suites"]["corpus"]["targets"]["sc-pnr-sky130"]["runs"][0]["rows"];
        let at = |id: &str| {
            rows.as_array()
                .unwrap()
                .iter()
                .find(|row| row["design_id"] == id)
                .unwrap()
        };
        let complete = at("complete");
        // `load` to `constraints` are elaboration, `lower` to `flatten` synthesis.
        assert_eq!(complete["stage_elaborate_wall_s"], 6.5);
        assert_eq!(complete["stage_elaborate_cpu_s"], 7.5);
        assert_eq!(complete["stage_elaborate_max_rss_mib"], 30.0);
        assert_eq!(complete["stage_synth_wall_s"], 10.25);
        assert_eq!(complete["stage_synth_max_rss_mib"], 50.0);
        // The placement page has the floorplan and global placement, not the synthesis steps.
        assert_eq!(complete["stage_placement_wall_s"], 7.0);
        assert_eq!(complete["stage_cts_wall_s"], 2.0);
        assert_eq!(complete["stage_routing_wall_s"], 20.0);
        let sum: f64 = ["elaborate", "synth", "placement", "cts", "routing"]
            .iter()
            .map(|stage| complete[format!("stage_{stage}_wall_s")].as_f64().unwrap())
            .sum();
        assert_eq!(sum, 45.75, "the stages add up to the steps of the run");
        assert_eq!(complete["until"], "routing");
        assert!(complete.get("failed_stage").is_none());
        // Failed in the map: the failure is in the synthesis stage, later stages have no cost.
        let map_failed = at("map_failed");
        assert_eq!(map_failed["failed_stage"], "synth");
        assert_eq!(map_failed["stage_synth_wall_s"], 9.0);
        assert!(map_failed.get("stage_placement_wall_s").is_none());
        // Failed in the detailed route: elaboration and synthesis are as in the complete run.
        let route_failed = at("route_failed");
        assert_eq!(route_failed["failed_stage"], "routing");
        assert_eq!(
            route_failed["stage_synth_wall_s"],
            complete["stage_synth_wall_s"]
        );
        assert_eq!(
            route_failed["stage_elaborate_wall_s"],
            complete["stage_elaborate_wall_s"]
        );
        // An old run without steps has a gap, never a zero.
        let old = at("old");
        for stage in ["elaborate", "synth", "placement", "cts", "routing"] {
            assert!(
                old.get(format!("stage_{stage}_wall_s")).is_none(),
                "{stage}"
            );
        }
    }

    #[test]
    fn a_row_has_no_stage_it_was_not_asked_to_run_until_the_run_says_so() {
        // Every recorded row ran the whole flow: it was asked to go up to the last stage.
        let f = (
            path("sc-pnr-sky130", "20261106T000000Z"),
            pnr_file("20261106T000000Z", &staged_rows()),
        );
        let v = render(&[f]);
        let rows = v["suites"]["corpus"]["targets"]["sc-pnr-sky130"]["runs"][0]["rows"]
            .as_array()
            .unwrap()
            .clone();
        assert!(rows.iter().all(|r| r["until"] == FLOW_STAGES[4]));
    }

    #[test]
    fn the_border_of_elaboration_and_synthesis_is_drawn_in_one_place() {
        for step in ["load", "read", "elaborate", "constraints"] {
            assert_eq!(pnr::stage_of(step), Some("elaborate"), "{step}");
        }
        for step in [
            "lower",
            "sweep",
            "opt",
            "clock_gate",
            "datapath",
            "map",
            "uniquify",
            "remap",
            "ties",
            "check",
            "verilog",
            "flatten",
        ] {
            assert_eq!(pnr::stage_of(step), Some("synth"), "{step}");
        }
        assert_eq!(pnr::stage_of("floorplan"), Some("placement"));
        assert_eq!(pnr::stage_of("groute"), Some("routing"));
    }
}
