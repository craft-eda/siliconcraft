//! `cargo xtask bench cts-attr`: the clock tree of a checkpoint, built and measured, in one table.
//!
//! `siliconcraft` (release) loads the checkpoint (a design placed and legal, before the clock trees) and
//! runs `cts.build`, `cts.refine` (left out with `--no-refine`) and `cts.report`, then reads the
//! register clock latencies with `timing.clock_latency`. With `--repair` it also sets the I/O
//! latency and runs the setup repair (`optimize`) and the hold repair (`optimize` with the phase `hold`). The table has the
//! skew and the tracking error, the latency (smallest, median, largest), the buffers and area
//! by role, the latency of the latest sink of each clock split by the role of the buffers on its
//! way, the trees below clock gates as `cts.build` reports them (the need of each in the
//! balance across gates, the part achieved and the miss, the shift of its sinks from the planned
//! to the legal places, the stem from the gate) in one summary line with the model skew after
//! the balance, at the legal places and with every need met, the worst clock slew, the wall time, CPU time and peak memory of the clock tree steps
//! (the run less a run that only loads the checkpoint), and the load average. One JSON file has
//! the same numbers. The fixture of its tests is the log text that the script prints.
//!
//! The numbers are those of the steps, so a change of the builder shows in one run. Not part of CI.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use crate::pulp::kit::Kit;

/// The command line.
pub struct Options {
    pub checkpoint: PathBuf,
    pub kit: Kit,
    pub threads: Option<u32>,
    pub timeout_s: Option<u64>,
    pub mem_cap_gib: Option<u64>,
    /// Knobs (`NAME=VALUE`), after the kit's.
    pub set: Vec<String>,
    /// Leave out `cts.refine`.
    pub no_refine: bool,
    /// Run the setup and hold repair after the tree.
    pub repair: bool,
    /// The result file.
    pub out: Option<PathBuf>,
}

/// One role of one clock.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct RoleRow {
    pub role: String,
    pub cells: u64,
    pub area_um2: f64,
    pub stages: u64,
    pub latency_ps: f64,
}

/// The latest sink of one clock and its roles.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct ClockAttr {
    pub clock: String,
    pub latest_pin: String,
    pub latency_ps: f64,
    pub start_ps: f64,
    pub roles: Vec<RoleRow>,
}

/// One pass of `cts.refine`: what the model predicted for its moves against what the timer
/// measured after them.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct PassRow {
    pub round: u64,
    pub pass: String,
    pub moves: u64,
    pub kept: bool,
    /// The skew and latency the model predicted; none for a pass with no prediction.
    pub predicted_skew_ps: Option<f64>,
    pub predicted_latency_ps: Option<f64>,
    pub skew_ps: f64,
    pub latency_ps: f64,
}

/// One tree below a clock gate, as `cts.build` built it (model figures).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct GatedRow {
    /// The root pin: the output of the gate.
    pub root: String,
    /// How much later the gate input above asks the tree to be (its need), in ps.
    pub need_ps: f64,
    /// How much later the balance made it.
    pub achieved_ps: f64,
    /// `achieved_ps` less `need_ps`.
    pub miss_ps: f64,
    /// The mean change of the latency of its sinks from the planned to the legal places, from
    /// the clock source (the trees above included).
    pub snap_ps: f64,
    /// The same from the gate input: the change its own places make.
    #[serde(default)]
    pub snap_own_ps: f64,
    /// The wire from the gate output to the first buffers or sinks, in um.
    pub stem_um: f64,
    /// The latest arrival at the end of that wire from the gate input, in ps.
    pub stem_ps: f64,
    /// The slack the balance left at the sink of the tree furthest below its target, in ps.
    #[serde(default)]
    pub residual_ps: f64,
    /// The finest resolution of a knob of the tree, in ps.
    #[serde(default)]
    pub resolution_ps: f64,
    /// Whether the residual is above the resolution: a gap with no knob below.
    #[serde(default)]
    pub in_gap: bool,
}

/// The gated trees of a design in one line: counts and means of the columns of [`GatedRow`],
/// and the model skew over all sinks after the balance, at the legal places and with every
/// need met exactly.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, Default)]
pub(crate) struct GatedSummary {
    pub trees: u64,
    /// Trees with a need (`need_ps` above 0).
    pub needs: u64,
    /// Means over the trees with a need.
    pub need_mean_ps: f64,
    pub achieved_mean_ps: f64,
    pub miss_mean_ps: f64,
    pub miss_abs_mean_ps: f64,
    /// Trees with a need missed by more than 10 ps either way.
    pub missed_over_10: u64,
    /// Means and largest over all gated trees.
    pub snap_mean_ps: f64,
    pub snap_max_ps: f64,
    #[serde(default)]
    pub snap_own_mean_ps: f64,
    pub stem_mean_um: f64,
    pub stem_mean_ps: f64,
    pub skew_balanced_ps: f64,
    pub skew_snapped_ps: f64,
    pub skew_needs_met_ps: f64,
    /// The trees whose residual is within the resolution of their knobs, and the mean of it.
    #[serde(default)]
    pub below_trees: u64,
    #[serde(default)]
    pub below_residual_mean_ps: f64,
    /// The trees whose residual is above it (a gap with no knob below), its mean and largest.
    #[serde(default)]
    pub gap_trees: u64,
    #[serde(default)]
    pub gap_residual_mean_ps: f64,
    #[serde(default)]
    pub gap_residual_max_ps: f64,
    /// The mean resolution over all trees, in ps.
    #[serde(default)]
    pub resolution_mean_ps: f64,
}

/// The mean of `v`; 0 for none.
#[allow(clippy::cast_precision_loss, reason = "a count of trees in a mean")]
fn mean(v: impl Iterator<Item = f64>) -> f64 {
    let (mut s, mut n) = (0.0, 0u64);
    for x in v {
        s += x;
        n += 1;
    }
    if n == 0 { 0.0 } else { s / n as f64 }
}

/// The summary of `rows` with the three model skews.
pub(crate) fn summarise(rows: &[GatedRow], skews: [f64; 3]) -> GatedSummary {
    let fl: Vec<&GatedRow> = rows.iter().filter(|r| r.need_ps > 0.0).collect();
    GatedSummary {
        trees: rows.len() as u64,
        needs: fl.len() as u64,
        need_mean_ps: mean(fl.iter().map(|r| r.need_ps)),
        achieved_mean_ps: mean(fl.iter().map(|r| r.achieved_ps)),
        miss_mean_ps: mean(fl.iter().map(|r| r.miss_ps)),
        miss_abs_mean_ps: mean(fl.iter().map(|r| r.miss_ps.abs())),
        missed_over_10: fl.iter().filter(|r| r.miss_ps.abs() > 10.0).count() as u64,
        snap_mean_ps: mean(rows.iter().map(|r| r.snap_ps)),
        snap_max_ps: rows.iter().map(|r| r.snap_ps).fold(0.0, f64::max),
        snap_own_mean_ps: mean(rows.iter().map(|r| r.snap_own_ps)),
        stem_mean_um: mean(rows.iter().map(|r| r.stem_um)),
        stem_mean_ps: mean(rows.iter().map(|r| r.stem_ps)),
        skew_balanced_ps: skews[0],
        skew_snapped_ps: skews[1],
        skew_needs_met_ps: skews[2],
        below_trees: rows.iter().filter(|r| !r.in_gap).count() as u64,
        below_residual_mean_ps: mean(rows.iter().filter(|r| !r.in_gap).map(|r| r.residual_ps)),
        gap_trees: rows.iter().filter(|r| r.in_gap).count() as u64,
        gap_residual_mean_ps: mean(rows.iter().filter(|r| r.in_gap).map(|r| r.residual_ps)),
        gap_residual_max_ps: rows
            .iter()
            .filter(|r| r.in_gap)
            .map(|r| r.residual_ps)
            .fold(0.0, f64::max),
        resolution_mean_ps: mean(rows.iter().map(|r| r.resolution_ps)),
    }
}

/// The time and memory of the clock tree steps.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, Default)]
pub(crate) struct Cost {
    pub wall_s: f64,
    pub cpu_s: f64,
    pub peak_mib: u64,
}

/// Everything the table shows.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub(crate) struct Table {
    pub buffers: u64,
    pub area_um2: f64,
    pub skew_ps: f64,
    pub track_worst_ps: f64,
    pub track_p95_ps: f64,
    pub slew_max_ps: f64,
    pub latency_min_ps: f64,
    pub latency_median_ps: f64,
    pub latency_max_ps: f64,
    pub sinks: u64,
    pub refined: bool,
    #[serde(default)]
    pub passes: Vec<PassRow>,
    pub attribution: Vec<ClockAttr>,
    /// The trees below clock gates as built.
    #[serde(default)]
    pub gated: Vec<GatedRow>,
    #[serde(default)]
    pub gated_summary: GatedSummary,
    pub setup: Option<String>,
    pub hold: Option<String>,
    pub cost: Cost,
    pub load_start: String,
    pub load_end: String,
}

/// The Tcl script of the run. `print` lines are what [`parse`] reads.
pub(crate) fn script(checkpoint: &Path, refine: bool, repair: bool, with_cts: bool) -> String {
    let mut s = String::new();
    let _ = writeln!(s, "checkpoint.load {{{}}}", checkpoint.display());
    if !with_cts {
        return s;
    }
    s.push_str(
        "proc kv {n v} { puts \"KV $n $v\" }\n\
         set b [cts.build -label cts]\n\
         kv build.buffers [dict get $b buffers]\n\
         kv build.area_um2 [dict get $b area_um2]\n\
         foreach k {model_global_skew_balanced_ps model_global_skew_ps model_global_skew_needs_met_ps} {\n\
         \tkv build.$k [dict get $b $k]\n\
         }\n\
         foreach t [dict get $b per_tree] {\n\
         \tif {[dict get $t gated]} {\n\
         \t\tputs \"GATED [dict get $t need_ps] [dict get $t achieved_ps] [dict get $t snap_shift_ps] [dict get $t snap_shift_own_ps] [dict get $t stem_um] [dict get $t stem_ps] [dict get $t residual_ps] [dict get $t resolution_ps] [expr {[dict get $t in_gap] ? 1 : 0}] [dict get $t root]\"\n\
         \t}\n\
         }\n",
    );
    if refine {
        s.push_str(
            "set r [cts.refine -label cts_refine]\n\
             set a [dict get $r after]\n\
             foreach k {latency_max_ps skew_ps slew_max_ps buffers area_um2 track_worst_ps track_p95_ps} {\n\
             \tkv refine.$k [dict get $a $k]\n\
             }\n\
             foreach p [dict get $r passes] {\n\
             \tset ps -\n\
             \tset pl -\n\
             \tif {[dict exists $p predicted] && [dict get $p predicted] ne {}} {\n\
             \t\tset ps [dict get $p predicted skew_ps]\n\
             \t\tset pl [dict get $p predicted latency_max_ps]\n\
             \t}\n\
             \tputs \"PASS [dict get $p round] [dict get $p pass] [dict get $p moves] [dict get $p kept] $ps $pl [dict get $p after skew_ps] [dict get $p after latency_max_ps]\"\n\
             }\n",
        );
    }
    s.push_str(
        "set cl [timing.clock_latency -label lat]\n\
         set lat {}\n\
         foreach s [dict get $cl sinks] {\n\
         \tif {[dict get $s kind] eq \"register\"} { lappend lat [dict get $s latency rise late] }\n\
         }\n\
         puts \"LATS [join $lat { }]\"\n\
         set rep [cts.report -label cts_report]\n\
         foreach a [dict get $rep attribution] {\n\
         \tputs \"ATTR [dict get $a clock] [dict get $a latest_pin] [dict get $a latency_ps] [dict get $a start_ps]\"\n\
         \tforeach r [dict get $a roles] {\n\
         \t\tputs \"ROLE [dict get $a clock] [dict get $r role] [dict get $r cells] [dict get $r area_um2] [dict get $r stages] [dict get $r latency_ps]\"\n\
         \t}\n\
         }\n",
    );
    if repair {
        s.push_str(
            "timing.set_io_latency -label io_latency\n\
             set o [optimize -stage post_cts -phases setup -legalize_changed -label timing_cts]\n\
             set s [dict get [lindex [dict get $o phases] 0] setup]\n\
             set o [optimize -stage post_cts -phases hold -legalize_changed -label timing_hold]\n\
             set h [dict get [lindex [dict get $o phases] 0] hold]\n\
             puts \"SETUP [dict get $s start] END [dict get $s end]\"\n\
             puts \"HOLD [dict get $h start] END [dict get $h end]\"\n",
        );
    }
    s
}

/// The row of a `GATED` line (the words after the tag): need, achieved, snap, own snap, stem
/// length and delay, residual, resolution and 0 or 1 for a gap, then the root pin (which may
/// hold spaces).
fn gated_row(w: &[&str]) -> Result<GatedRow> {
    let num = |w: &str| -> Result<f64> { w.parse().with_context(|| format!("`{w}` is no number")) };
    let [
        need,
        achieved,
        snap,
        snap_own,
        stem_um,
        stem_ps,
        residual,
        resolution,
        gap,
        root @ ..,
    ] = w
    else {
        bail!("a GATED line with {} words", w.len());
    };
    let (need, achieved) = (num(need)?, num(achieved)?);
    Ok(GatedRow {
        root: root.join(" "),
        need_ps: need,
        achieved_ps: achieved,
        miss_ps: achieved - need,
        snap_ps: num(snap)?,
        snap_own_ps: num(snap_own)?,
        stem_um: num(stem_um)?,
        stem_ps: num(stem_ps)?,
        residual_ps: num(residual)?,
        resolution_ps: num(resolution)?,
        in_gap: *gap == "1",
    })
}

/// Reads the lines of [`script`] from the log of the run.
pub(crate) fn parse(log: &str) -> Result<Table> {
    let mut t = Table::default();
    let mut lat: Vec<f64> = Vec::new();
    let mut skews = [0.0; 3];
    let num = |w: &str| -> Result<f64> { w.parse().with_context(|| format!("`{w}` is no number")) };
    let int = |w: &str| -> Result<u64> { w.parse().with_context(|| format!("`{w}` is no count")) };
    for line in log.lines() {
        // The log shows a `puts` as a note: `note[APP1316]: <text>`.
        let line = line.strip_prefix("note[APP1316]: ").unwrap_or(line);
        let w: Vec<&str> = line.split_whitespace().collect();
        match w.as_slice() {
            ["KV", name, v] => {
                match *name {
                    "build.buffers" | "refine.buffers" => {
                        t.refined |= *name == "refine.buffers";
                        t.buffers = int(v)?;
                        continue;
                    }
                    _ => {}
                }
                let x = num(v)?;
                match *name {
                    "build.area_um2" if !t.refined => t.area_um2 = x,
                    "refine.area_um2" => t.area_um2 = x,
                    "refine.skew_ps" => t.skew_ps = x,
                    "refine.slew_max_ps" => t.slew_max_ps = x,
                    "refine.track_worst_ps" => t.track_worst_ps = x,
                    "refine.track_p95_ps" => t.track_p95_ps = x,
                    "build.model_global_skew_balanced_ps" => skews[0] = x,
                    "build.model_global_skew_ps" => skews[1] = x,
                    "build.model_global_skew_needs_met_ps" => skews[2] = x,
                    _ => {}
                }
            }
            ["PASS", round, pass, moves, kept, ps, pl, skew, lat] => {
                let opt = |w: &str| -> Result<Option<f64>> {
                    if *w == *"-" {
                        Ok(None)
                    } else {
                        num(w).map(Some)
                    }
                };
                t.passes.push(PassRow {
                    round: int(round)?,
                    pass: (*pass).to_owned(),
                    moves: int(moves)?,
                    kept: matches!(*kept, "1" | "true"),
                    predicted_skew_ps: opt(ps)?,
                    predicted_latency_ps: opt(pl)?,
                    skew_ps: num(skew)?,
                    latency_ps: num(lat)?,
                });
            }
            ["GATED", rest @ ..] => t.gated.push(gated_row(rest)?),
            ["LATS", values @ ..] => {
                for v in values {
                    lat.push(num(v)?);
                }
            }
            ["ATTR", clock, pin, latency, start] => t.attribution.push(ClockAttr {
                clock: (*clock).to_owned(),
                latest_pin: (*pin).to_owned(),
                latency_ps: num(latency)?,
                start_ps: num(start)?,
                roles: Vec::new(),
            }),
            ["ROLE", clock, role, cells, area, stages, ps] => {
                let Some(a) = t.attribution.iter_mut().rfind(|a| a.clock == *clock) else {
                    bail!("a ROLE line before its ATTR line: {line}");
                };
                a.roles.push(RoleRow {
                    role: (*role).to_owned(),
                    cells: int(cells)?,
                    area_um2: num(area)?,
                    stages: int(stages)?,
                    latency_ps: num(ps)?,
                });
            }
            ["SETUP", ..] => t.setup = Some(line["SETUP ".len()..].to_owned()),
            ["HOLD", ..] => t.hold = Some(line["HOLD ".len()..].to_owned()),
            _ => {}
        }
    }
    if lat.is_empty() {
        bail!("the run timed no register clock pin (no LATS line)");
    }
    t.gated_summary = summarise(&t.gated, skews);
    lat.sort_by(f64::total_cmp);
    t.sinks = u64::try_from(lat.len())?;
    let (lo, med, hi) = (lat[0], lat[lat.len() / 2], lat[lat.len() - 1]);
    t.latency_min_ps = lo;
    t.latency_median_ps = med;
    t.latency_max_ps = hi;
    if !t.refined {
        t.skew_ps = hi - lo;
    }
    Ok(t)
}

/// The passes of `cts.refine`: the skew and latency predicted for the moves of each, against
/// the timer's after them.
fn render_passes(s: &mut String, passes: &[PassRow]) {
    if passes.is_empty() {
        return;
    }
    let _ = writeln!(
        s,
        "\n{:<5} {:<9} {:>5} {:>5} {:>18} {:>20}",
        "round", "pass", "moves", "kept", "skew pred/meas ps", "latency pred/meas ps"
    );
    let pair = |pred: Option<f64>, meas: f64| match pred {
        Some(x) => format!("{x:.1} / {meas:.1}"),
        None => format!("- / {meas:.1}"),
    };
    for p in passes {
        let _ = writeln!(
            s,
            "{:<5} {:<9} {:>5} {:>5} {:>18} {:>20}",
            p.round,
            p.pass,
            p.moves,
            p.kept,
            pair(p.predicted_skew_ps, p.skew_ps),
            pair(p.predicted_latency_ps, p.latency_ps)
        );
    }
}

/// The summary of the gated trees: the needs (need, achieved, miss), the snap shift and the
/// stem, and the model skew after the balance, at the legal places and with the needs met.
fn render_gated(s: &mut String, g: &GatedSummary) {
    let _ = writeln!(
        s,
        "{:<22} {} trees, {} with a need: need {:.1}, achieved {:.1}, miss {:+.1} (|miss| {:.1}, {} beyond 10 ps)",
        "gated needs (mean ps)",
        g.trees,
        g.needs,
        g.need_mean_ps,
        g.achieved_mean_ps,
        g.miss_mean_ps,
        g.miss_abs_mean_ps,
        g.missed_over_10
    );
    let _ = writeln!(
        s,
        "{:<22} snap {:+.1} ps mean ({:+.1} own), {:+.1} ps max; stem {:.1} um, {:.1} ps",
        "gated snap, stem",
        g.snap_mean_ps,
        g.snap_own_mean_ps,
        g.snap_max_ps,
        g.stem_mean_um,
        g.stem_mean_ps
    );
    let _ = writeln!(
        s,
        "{:<22} {} trees below the resolution ({:.2} ps mean, resolution {:.2} ps mean), {} in a gap with no knob below ({:.1} ps mean, {:.1} ps largest)",
        "gated residual",
        g.below_trees,
        g.below_residual_mean_ps,
        g.resolution_mean_ps,
        g.gap_trees,
        g.gap_residual_mean_ps,
        g.gap_residual_max_ps
    );
    let _ = writeln!(
        s,
        "{:<22} balanced {:.1}, legal {:.1}, needs met {:.1} ps",
        "model skew", g.skew_balanced_ps, g.skew_snapped_ps, g.skew_needs_met_ps
    );
}

/// The table as text.
pub(crate) fn render(t: &Table) -> String {
    let mut s = String::new();
    let _ = writeln!(
        s,
        "{:<22} {}",
        "tree",
        if t.refined {
            "cts.build + cts.refine"
        } else {
            "cts.build"
        }
    );
    let row = |s: &mut String, k: &str, v: String| {
        let _ = writeln!(s, "{k:<22} {v}");
    };
    row(&mut s, "sinks", t.sinks.to_string());
    row(&mut s, "skew (ps)", format!("{:.1}", t.skew_ps));
    if t.refined {
        row(
            &mut s,
            "tracking worst/p95",
            format!("{:.1} / {:.1} ps", t.track_worst_ps, t.track_p95_ps),
        );
        row(
            &mut s,
            "worst clock slew",
            format!("{:.1} ps", t.slew_max_ps),
        );
    }
    row(
        &mut s,
        "latency min/med/max",
        format!(
            "{:.1} / {:.1} / {:.1} ps",
            t.latency_min_ps, t.latency_median_ps, t.latency_max_ps
        ),
    );
    row(
        &mut s,
        "buffers, area",
        format!("{}, {:.1} um2", t.buffers, t.area_um2),
    );
    render_gated(&mut s, &t.gated_summary);
    render_passes(&mut s, &t.passes);
    for a in &t.attribution {
        let _ = writeln!(
            s,
            "\nclock {}: latest sink {} at {:.1} ps (start {:.1} ps)",
            a.clock, a.latest_pin, a.latency_ps, a.start_ps
        );
        let _ = writeln!(
            s,
            "  {:<8} {:>7} {:>10} {:>7} {:>10} {:>6}",
            "role", "cells", "area um2", "stages", "ps", "%"
        );
        let span = a.latency_ps - a.start_ps;
        for r in &a.roles {
            if r.cells == 0 && r.stages == 0 {
                continue;
            }
            let share = if span > 0.0 {
                100.0 * r.latency_ps / span
            } else {
                0.0
            };
            let _ = writeln!(
                s,
                "  {:<8} {:>7} {:>10.1} {:>7} {:>10.1} {:>6.1}",
                r.role, r.cells, r.area_um2, r.stages, r.latency_ps, share
            );
        }
    }
    s.push('\n');
    row(
        &mut s,
        "cts wall, cpu, peak",
        format!(
            "{:.1} s, {:.1} s, {} MiB",
            t.cost.wall_s, t.cost.cpu_s, t.cost.peak_mib
        ),
    );
    row(
        &mut s,
        "load average",
        format!("{} at start, {} at end", t.load_start, t.load_end),
    );
    if let Some(x) = &t.setup {
        row(&mut s, "setup (start, end)", x.clone());
    }
    if let Some(x) = &t.hold {
        row(&mut s, "hold (start, end)", x.clone());
    }
    s
}

/// The `--set` arguments of the kit's clock tree knobs, then `set`.
fn knob_args(cts: &crate::pulp::kit::CtsKit, set: &[String], threads: u32) -> Vec<String> {
    let mut v = Vec::new();
    let mut add = |kv: String| {
        v.push("--set".to_owned());
        v.push(kv);
    };
    if let serde_json::Value::Object(m) = cts.knobs() {
        for (k, x) in m {
            let text = match x {
                serde_json::Value::String(s) => s,
                other => other.to_string(),
            };
            add(format!("{k}={text}"));
        }
    }
    add("timing.clocks=propagated".to_owned());
    add("timing.wire=steiner".to_owned());
    add(format!("run.threads={threads}"));
    for s in set {
        add(s.clone());
    }
    v
}

/// The first number of a load average triple: the one-minute load.
fn one_minute(triple: &str) -> String {
    triple
        .split_whitespace()
        .next()
        .unwrap_or("unknown")
        .to_owned()
}

/// Runs one script under `measure`; returns the cost and the log text.
fn run_script(
    exe: &Path,
    sc: &Path,
    work: &Path,
    name: &str,
    text: &str,
    args: &[String],
    limits: (u64, u64),
) -> Result<(crate::pulp::proctree::Measured, String)> {
    let file = work.join(format!("{name}.tcl"));
    std::fs::write(&file, text)?;
    let mut cmdline = vec![
        sc.display().to_string(),
        "run".to_owned(),
        file.display().to_string(),
        "--color".to_owned(),
        "never".to_owned(),
        "--run-dir".to_owned(),
        format!("run-{name}"),
    ];
    cmdline.extend(args.iter().cloned());
    let (m, log) = crate::pulp::proc::measure(exe, work, work, name, limits.0, limits.1, &cmdline)?;
    let log_text = std::fs::read_to_string(&log).unwrap_or_default();
    if m.exit_code != Some(0) {
        bail!(
            "siliconcraft run {name} failed ({m:?}); log {}:\n{}",
            log.display(),
            crate::pulp::proc::tail(&log, 40)
        );
    }
    std::fs::remove_dir_all(work.join(format!("run-{name}"))).ok();
    Ok((m, log_text))
}

/// Runs the bench and prints the table; returns the path of the JSON file.
pub fn run(root: &Path, o: &Options) -> Result<PathBuf> {
    let checkpoint =
        std::fs::canonicalize(&o.checkpoint).with_context(|| o.checkpoint.display().to_string())?;
    let timeout_s = o.timeout_s.unwrap_or(3600);
    let mem_cap_gib = o.mem_cap_gib.unwrap_or(16);
    crate::pulp::proc::check_mem_cap(mem_cap_gib, crate::pulp::proc::mem_available_kib()?)?;
    let threads = o.threads.unwrap_or_else(crate::pulp::host::physical_cores);
    let config_text = std::fs::read_to_string(root.join(crate::pulp::kit_table::CONFIG))
        .with_context(|| crate::pulp::kit_table::CONFIG.to_owned())?;
    let cts = crate::pulp::kit::cts_kit(&config_text, o.kit)?
        .context("the kit has no clock tree data (`cts_cells`)")?;
    let sc = crate::ref_designs::sc_binary(root)?;
    let exe = std::env::current_exe().context("the xtask binary")?;
    let args = knob_args(&cts, &o.set, threads);
    let work = root
        .join("out/cts-attr")
        .join(crate::pulp::results::now_stamp());
    std::fs::create_dir_all(&work)?;
    let limits = (timeout_s, mem_cap_gib);
    let load_start = one_minute(&crate::pulp::host::load_average());
    let (m_read, _) = run_script(
        &exe,
        &sc,
        &work,
        "sc-read",
        &script(&checkpoint, false, false, false),
        &args,
        limits,
    )?;
    let (m, log) = run_script(
        &exe,
        &sc,
        &work,
        "sc-cts",
        &script(&checkpoint, !o.no_refine, o.repair, true),
        &args,
        limits,
    )?;
    let mut t = parse(&log)?;
    t.cost = Cost {
        wall_s: (m.wall_s - m_read.wall_s).max(0.0),
        cpu_s: (m.cpu_s - m_read.cpu_s).max(0.0),
        peak_mib: m.max_rss_kib.max(m.sampled_peak_kib) / 1024,
    };
    t.load_start = load_start;
    t.load_end = one_minute(&crate::pulp::host::load_average());
    print!("{}", render(&t));
    let out = o.out.clone().unwrap_or_else(|| work.join("cts-attr.json"));
    std::fs::write(&out, serde_json::to_string_pretty(&t)? + "\n")?;
    println!("wrote {}", out.display());
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    const LOG: &str = "\
KV build.buffers 120
KV build.area_um2 1000.5
KV refine.latency_max_ps 900.0
KV refine.skew_ps 55.5
KV refine.slew_max_ps 310.0
KV refine.buffers 118
KV refine.area_um2 990.25
KV refine.track_worst_ps 40.0
KV refine.track_p95_ps 22.5
PASS 1 speed 8 true 40.5 400.5 42.5 402.5
PASS 1 recover 3 0 - - 34.0 399.0
note[APP1316]: LATS 800.0 900.0 850.0
ATTR clk top/r0/CLK 900.0 100.0
ROLE clk port 0 0.0 1 10.0
ROLE clk cluster 100 600.0 2 500.0
ROLE clk delay 18 390.25 1 290.0
SETUP -5.0 END 1.0
";

    #[test]
    fn the_log_gives_every_field_of_the_table() {
        let t = parse(LOG).unwrap();
        assert!(t.refined);
        assert_eq!(t.passes.len(), 2);
        assert_eq!(t.passes[0].predicted_skew_ps, Some(40.5));
        assert!(t.passes[0].kept && !t.passes[1].kept);
        assert_eq!(t.passes[1].predicted_latency_ps, None);
        assert!(render(&t).contains("40.5 / 42.5"));
        assert_eq!((t.buffers, t.area_um2), (118, 990.25));
        assert_eq!((t.skew_ps, t.slew_max_ps), (55.5, 310.0));
        assert_eq!((t.track_worst_ps, t.track_p95_ps), (40.0, 22.5));
        assert_eq!(
            (
                t.sinks,
                t.latency_min_ps,
                t.latency_median_ps,
                t.latency_max_ps
            ),
            (3, 800.0, 850.0, 900.0)
        );
        assert_eq!(t.attribution.len(), 1);
        let a = &t.attribution[0];
        assert_eq!(
            (a.latest_pin.as_str(), a.latency_ps, a.start_ps),
            ("top/r0/CLK", 900.0, 100.0)
        );
        assert_eq!(a.roles.len(), 3);
        assert_eq!(
            a.roles[2],
            RoleRow {
                role: "delay".into(),
                cells: 18,
                area_um2: 390.25,
                stages: 1,
                latency_ps: 290.0
            }
        );
        assert_eq!(t.setup.as_deref(), Some("-5.0 END 1.0"));
        assert_eq!(t.hold, None);
    }

    #[test]
    fn the_table_has_the_fields_and_the_role_shares() {
        let mut t = parse(LOG).unwrap();
        t.cost = Cost {
            wall_s: 1.5,
            cpu_s: 6.0,
            peak_mib: 700,
        };
        t.load_start = "3.0".into();
        t.load_end = "4.0".into();
        let s = render(&t);
        let r = |k: &str, v: &str| format!("{k:<22} {v}");
        let wants = [
            r("skew (ps)", "55.5"),
            r("tracking worst/p95", "40.0 / 22.5 ps"),
            r("worst clock slew", "310.0 ps"),
            r("latency min/med/max", "800.0 / 850.0 / 900.0 ps"),
            r("buffers, area", "118, 990.2 um2"),
            "clock clk: latest sink top/r0/CLK at 900.0 ps (start 100.0 ps)".to_owned(),
            "  cluster      100      600.0       2      500.0   62.5".to_owned(),
            r("cts wall, cpu, peak", "1.5 s, 6.0 s, 700 MiB"),
            r("load average", "3.0 at start, 4.0 at end"),
            r("setup (start, end)", "-5.0 END 1.0"),
        ];
        for want in &wants {
            assert!(s.contains(want.as_str()), "{want:?} missing in\n{s}");
        }
        // A role with no cell and no stage is left out.
        assert!(!s.contains(" tune "), "{s}");
    }

    #[test]
    fn the_gated_columns_add_up() {
        let log = "\
KV build.model_global_skew_balanced_ps 120.0
KV build.model_global_skew_ps 150.0
KV build.model_global_skew_needs_met_ps 90.0
GATED 40.0 25.0 30.0 3.0 12.5 210.0 0.25 0.5 0 top/cg0/GCLK
GATED 0 0 20.0 0.0 7.5 190.0 0.5 0.5 0 top/cg1/GCLK
GATED 10.0 30.0 -4.0 -6.0 0.0 150.0 12.0 0.25 1 top/cg 2/GCLK
LATS 1.0
";
        let t = parse(log).unwrap();
        assert_eq!(t.gated.len(), 3);
        assert_eq!(t.gated[2].root, "top/cg 2/GCLK");
        for r in &t.gated {
            assert!(
                (r.miss_ps - (r.achieved_ps - r.need_ps)).abs() < 1e-9,
                "{r:?}"
            );
        }
        let g = t.gated_summary;
        assert_eq!((g.trees, g.needs, g.missed_over_10), (3, 2, 2));
        assert!((g.need_mean_ps - 25.0).abs() < 1e-9);
        assert!((g.achieved_mean_ps - 27.5).abs() < 1e-9);
        // The mean miss is the mean achieved less the mean need, over the same trees.
        assert!((g.miss_mean_ps - (g.achieved_mean_ps - g.need_mean_ps)).abs() < 1e-9);
        assert!((g.miss_abs_mean_ps - 17.5).abs() < 1e-9);
        assert!((g.snap_mean_ps - 46.0 / 3.0).abs() < 1e-9);
        assert!((g.snap_max_ps - 30.0).abs() < 1e-9);
        assert!((g.snap_own_mean_ps + 1.0).abs() < 1e-9);
        assert!((g.stem_mean_ps - 550.0 / 3.0).abs() < 1e-9);
        assert_eq!(
            (g.skew_balanced_ps, g.skew_snapped_ps, g.skew_needs_met_ps),
            (120.0, 150.0, 90.0)
        );
        // Two trees end within the resolution of their knobs, one in a gap with no knob below.
        assert_eq!((g.below_trees, g.gap_trees), (2, 1));
        assert!((g.below_residual_mean_ps - 0.375).abs() < 1e-9);
        assert!((g.gap_residual_mean_ps - 12.0).abs() < 1e-9);
        assert!((g.gap_residual_max_ps - 12.0).abs() < 1e-9);
        assert!((g.resolution_mean_ps - 1.25 / 3.0).abs() < 1e-9);
        assert!(t.gated[2].in_gap && !t.gated[0].in_gap && !t.gated[1].in_gap);
        let s = render(&t);
        for want in [
            "2 trees below the resolution (0.38 ps mean, resolution 0.42 ps mean), 1 in a gap with no knob below (12.0 ps mean, 12.0 ps largest)",
            "3 trees, 2 with a need: need 25.0, achieved 27.5, miss +2.5 (|miss| 17.5, 2 beyond 10 ps)",
            "snap +15.3 ps mean (-1.0 own), +30.0 ps max; stem 6.7 um, 183.3 ps",
            "balanced 120.0, legal 150.0, needs met 90.0 ps",
        ] {
            assert!(s.contains(want), "{want:?} missing in\n{s}");
        }
    }

    #[test]
    fn a_log_without_latency_or_a_stray_role_is_refused() {
        assert!(parse("KV build.buffers 1\n").is_err());
        assert!(parse("LATS 1.0\nROLE clk port 0 0.0 1 1.0\n").is_err());
    }

    #[test]
    fn the_script_runs_the_steps_asked_for() {
        let ck = Path::new("/x/pre.sckpt");
        let load = script(ck, true, true, false);
        assert_eq!(load, "checkpoint.load {/x/pre.sckpt}\n");
        let full = script(ck, true, true, true);
        for want in [
            "cts.build",
            "cts.refine",
            "cts.report",
            "timing.clock_latency",
            "optimize",
            "-phases hold",
        ] {
            assert!(full.contains(want), "{want}");
        }
        let plain = script(ck, false, false, true);
        assert!(
            !plain.contains("cts.refine")
                && !plain.contains("optimize")
                && !plain.contains("-phases hold")
        );
    }
}
