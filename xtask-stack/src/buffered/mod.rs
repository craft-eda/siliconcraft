//! `cargo xtask bench buffered-model --design <variant> [--kit sky130] [--set NAME=VALUE]`: the
//! buffered-net model of the timer (`timing.buffered`) against the real buffer trees of
//! the stage `buffer`, on a corpus design.
//!
//! Two measurement points, each from a checkpoint of the corpus place-and-route flow
//! (`bench corpus pnr`, run here up to the step that is needed, with its `stop_after` option):
//!
//! - `trial`: the checkpoint of `ties`, the unbuffered netlist (the step before `drc_before`),
//!   at the stage `buffer`'s trial placement. The real side is the reference entry point (`sc_cmd_timing::reference`): the trees of
//!   the stage `buffer` and, as a second column, its repair rounds, built in a database of its own and
//!   read.
//! - `committed`: the checkpoint of `global`, after global placement of the netlist with its
//!   trees stripped (the pass `remove_buffers`), at the committed placement. The real side is the
//!   same entry point, new buffers placed where the trees put them.
//!
//! Both sides are timed with `timing.delay_calc = correlate` and the kit wire RC (the flow's
//! own buffering knobs). The variants of the model are read from the same unbuffered timer
//! setup, one timer each; the join is per original net and per sink, in the order of the
//! original netlist. The numbers are in [`report`]; the limits are in
//! `bench/reference/buffered-model.toml`, checked for the variant they name. Not part of CI.

pub mod report;

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use sc_cmd_timing::reference::{Measurement, Point, VariantSpec, measure};
use serde::{Deserialize, Serialize};

use self::report::{BinRow, MIN_COUNT, Obs, VariantReport, variant_report};

/// The stored limits.
const LIMITS: &str = "bench/reference/buffered-model.toml";

/// The command line.
pub struct Opts {
    pub designs: Vec<String>,
    pub kit: crate::pulp::kit::Kit,
    pub set: Vec<String>,
    pub points: Vec<String>,
    pub no_repair: bool,
    pub sweep: Option<PathBuf>,
    pub threads: usize,
    pub out: Option<PathBuf>,
}

/// The variants of the model, side by side: the default, the gain depth, the whole model, the
/// branch rule, the slew rule, the continuous depth, the cluster tree and the bound wire.
#[must_use]
pub fn variants() -> Vec<VariantSpec> {
    let v = |name: &str, knobs: &[&str]| VariantSpec {
        name: name.to_owned(),
        knobs: knobs.iter().map(|s| (*s).to_owned()).collect(),
    };
    let all = "timing.buffered_variant=\"all\"";
    vec![
        v("chain_branch", &[]),
        v("chain_gain", &["timing.buffered_variant=\"chain_gain\""]),
        v("all", &[all]),
        v("all_isolate", &[all, "timing.buffered_branch=\"isolate\""]),
        v("all_limit", &[all, "timing.buffered_slew=\"limit\""]),
        v(
            "all_continuous",
            &[all, "timing.buffered_depth=\"continuous\""],
        ),
        v(
            "cluster_tree",
            &["timing.buffered_variant=\"cluster_tree\""],
        ),
        v("all_bound", &[all, "timing.buffered_wire=\"bound\""]),
    ]
}

/// Alpert et al. TCAD 2006 against ours.
#[derive(Debug, Serialize)]
pub struct AlpertRow {
    /// The class of nets.
    pub class: &'static str,
    /// Their average relative error in percent, and where it is.
    pub theirs_pct: &'static str,
    /// Our mean absolute relative error of the hop in percent over the class.
    pub ours_mean_abs_pct: Option<f64>,
    /// Sinks in our class.
    pub count: usize,
}

/// The mean absolute relative error of `obs` in percent.
fn mean_abs_pct(obs: &[&Obs]) -> Option<f64> {
    (!obs.is_empty()).then(|| {
        #[allow(clippy::cast_precision_loss, reason = "a count")]
        let n = obs.len() as f64;
        100.0
            * obs
                .iter()
                .map(|o| ((o.model - o.real) / o.real.abs().max(report::REL_FLOOR_PS)).abs())
                .sum::<f64>()
            / n
    })
}

/// Their points next to ours for the same classes. Theirs are against van Ginneken under Elmore
/// delay with one ideal buffer; ours are against the stage `buffer`'s trees under the timer.
#[must_use]
pub fn alpert(obs: &[Obs]) -> Vec<AlpertRow> {
    let class = |f: &dyn Fn(&Obs) -> bool| obs.iter().filter(|o| f(o)).collect::<Vec<_>>();
    let rows = [
        (
            "two-pin nets",
            "under 1 % (p. 1142)",
            class(&|o| o.fanout == 1),
        ),
        (
            "random multi-sink nets",
            "0.8 to 1.1 % (p. 1145)",
            class(&|o| (2..=32).contains(&o.fanout)),
        ),
        ("industrial nets, all", "5.2 % (p. 1146)", class(&|_| true)),
    ];
    rows.into_iter()
        .map(|(c, t, v)| AlpertRow {
            class: c,
            theirs_pct: t,
            ours_mean_abs_pct: mean_abs_pct(&v),
            count: v.len(),
        })
        .collect()
}

/// The report of one design at one point.
#[derive(Debug, Serialize)]
pub struct PointReport {
    /// `cva6.default`.
    pub design: String,
    /// `trial` or `committed`.
    pub point: String,
    /// Nets read, and sinks.
    pub nets: usize,
    /// Sinks.
    pub sinks: usize,
    /// The optimal spacing in um and the steady slew in ps.
    pub spacing_um: Option<f64>,
    /// The steady slew of the best cell.
    pub steady_slew_ps: Option<f64>,
    /// Buffers the stage `buffer` committed in the reference run (trees alone).
    pub tree_buffers: u64,
    /// Nets with a real tree, trees alone.
    pub nets_with_tree: usize,
    /// Nets whose driver the repair resized.
    pub nets_resized_by_repair: usize,
    /// Every variant against the trees alone.
    pub variants: Vec<VariantReport>,
    /// Every variant against the trees with the repair rounds, when they ran.
    pub variants_vs_repaired: Vec<VariantReport>,
    /// The points of Alpert et al. next to ours, from the variant `all` against the trees alone.
    pub alpert: Vec<AlpertRow>,
    /// The `OPT` diagnostics of the reference run with the trees alone, by code.
    pub tree_notes: std::collections::BTreeMap<String, u64>,
    /// The same with the repair rounds.
    pub repaired_notes: std::collections::BTreeMap<String, u64>,
    /// The times in seconds.
    pub times: Times,
    /// The load average at the start and the end.
    pub load: (String, String),
}

/// The times.
#[allow(
    clippy::struct_field_names,
    reason = "the unit is part of each name in the JSON"
)]
#[derive(Debug, Serialize)]
pub struct Times {
    /// The trial placement.
    pub place_s: f64,
    /// The timer without the model.
    pub unbuffered_s: f64,
    /// The reference run, trees alone.
    pub reference_trees_s: f64,
    /// The whole measurement.
    pub total_s: f64,
}

/// Builds the report of a measurement.
#[must_use]
pub fn point_report(
    design: &str,
    point: &str,
    me: &Measurement,
    total_s: f64,
    load: (String, String),
) -> PointReport {
    let variants: Vec<VariantReport> = me
        .models
        .iter()
        .map(|(n, r)| variant_report(me, n, r, &me.trees))
        .collect();
    let variants_vs_repaired = me.repaired.as_ref().map_or_else(Vec::new, |rep| {
        me.models
            .iter()
            .map(|(n, r)| variant_report(me, n, r, rep))
            .collect()
    });
    let primary = me
        .models
        .iter()
        .find(|(n, _)| n == "all")
        .or(me.models.first());
    let alpert = primary.map_or_else(Vec::new, |(_, r)| {
        let obs = report::observations(me, r, &me.trees, |i| {
            r.nets[i].flag && me.trees.nets[i].flag
        });
        alpert(&obs)
    });
    PointReport {
        design: design.to_owned(),
        point: point.to_owned(),
        nets: me.nets.len(),
        sinks: me.nets.iter().map(|n| n.sinks.len()).sum(),
        spacing_um: me.spacing.map(|s| s.0),
        steady_slew_ps: me.spacing.map(|s| s.1),
        tree_buffers: me.tree_buffers,
        tree_notes: me.tree_notes.clone(),
        repaired_notes: me.repaired_notes.clone(),
        nets_with_tree: me.trees.nets.iter().filter(|n| n.flag).count(),
        nets_resized_by_repair: me
            .repaired
            .as_ref()
            .map_or(0, |r| r.nets.iter().filter(|n| n.resized).count()),
        variants,
        variants_vs_repaired,
        alpert,
        times: Times {
            place_s: me.place_secs,
            unbuffered_s: me.unbuffered.secs,
            reference_trees_s: me.tree_secs,
            total_s,
        },
        load,
    }
}

/// The limits of one design at one point, for the variant they name.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Limits {
    pub name: String,
    pub point: String,
    /// The variant that is gated.
    pub variant: String,
    /// The least rho a gated bin may have (the gate form of `bench timing-correlate`).
    pub rho_min: f64,
    /// The largest absolute median relative error of a gated bin.
    pub median_rel_max: f64,
    /// The least rho of the per-net worst slack.
    pub criticality_rho_min: f64,
    /// The least overlap of the 1 % most critical nets.
    pub top1_min: f64,
    /// The least overlap of the 5 % most critical nets.
    pub top5_min: f64,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct LimitsFile {
    design: Vec<Limits>,
}

/// The gated tables: delay by length and by fanout. A bin is gated from [`MIN_COUNT`] sinks.
fn gated(v: &VariantReport) -> impl Iterator<Item = (&'static str, &BinRow)> {
    let l = v.delay_by_length.iter().map(|b| ("length", b));
    let f = v.delay_by_fanout.iter().map(|b| ("fanout", b));
    l.chain(f).filter(|(_, b)| b.count >= MIN_COUNT)
}

/// The misses of `v` against `lim`: one line each.
#[must_use]
pub fn check(v: &VariantReport, lim: &Limits) -> Vec<String> {
    let mut miss = Vec::new();
    if gated(v).next().is_none() {
        miss.push("no bin has enough sinks to gate (a vacuous gate is a miss)".to_owned());
    }
    for (t, b) in gated(v) {
        match b.rho {
            Some(r) if r >= lim.rho_min => {}
            r => miss.push(format!(
                "{t} bin {}: rho {r:?} below {}",
                b.bin, lim.rho_min
            )),
        }
        match b.median_rel {
            Some(m) if m.abs() <= lim.median_rel_max => {}
            m => miss.push(format!(
                "{t} bin {}: median error {m:?} beyond {}",
                b.bin, lim.median_rel_max
            )),
        }
    }
    let c = &v.criticality;
    for (what, got, min) in [
        ("criticality rho", c.rho, lim.criticality_rho_min),
        ("top 1 % overlap", c.top1, lim.top1_min),
        ("top 5 % overlap", c.top5, lim.top5_min),
    ] {
        match got {
            Some(x) if x >= min => {}
            x => miss.push(format!("{what} {x:?} below {min}")),
        }
    }
    miss
}

/// The checkpoint of `step` in the flow folder `logs` for `variant`.
fn checkpoint(logs: &Path, variant: &str, threads: usize, step: &str) -> Result<PathBuf> {
    // The flow folder of the variant holds one `t<threads>` folder per run; the run of this
    // sweep is the one that has the step.
    let mut runs: Vec<PathBuf> = std::fs::read_dir(logs.join(variant))
        .with_context(|| format!("no flow folder for {variant} in {}", logs.display()))?
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .is_some_and(|n| n.to_string_lossy().starts_with('t'))
        })
        .collect();
    runs.sort();
    let want = format!("t{threads}");
    runs.sort_by_key(|p| p.file_name().is_none_or(|n| *n != *want));
    for run in runs {
        let dir = run.join(format!("run-{step}")).join("checkpoints");
        let found = std::fs::read_dir(&dir)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .find(|p| p.extension().is_some_and(|e| e == "sckpt"));
        if let Some(f) = found {
            return Ok(f);
        }
    }
    bail!(
        "no checkpoint of `{step}` under {}: the flow stopped before it (read the failed step in \
         that folder's logs)",
        logs.join(variant).display()
    )
}

/// The knobs of the flow's steps (`sets.txt`: the flow's `--set` arguments, one per line).
fn flow_sets(logs: &Path, variant: &str) -> Result<Vec<String>> {
    let text = std::fs::read_to_string(logs.join(variant).join("sets.txt"))
        .with_context(|| format!("no sets.txt for {variant} in {}", logs.display()))?;
    Ok(text
        .lines()
        .filter(|l| *l != "--set" && !l.is_empty() && !l.starts_with("run.threads="))
        .map(str::to_owned)
        .collect())
}

/// Runs the flow of `design` up to `stop`, keeping the checkpoints of `ties` and `global`.
fn run_flow(root: &Path, o: &Opts, design: &str, stop: &str) -> Result<PathBuf> {
    let keep: Vec<String> = ["ties", "global"]
        .iter()
        .filter(|s| **s == "ties" || stop == "global")
        .map(|s| (*s).to_owned())
        .collect();
    crate::pulp::pnr::run(
        root,
        &crate::pulp::pnr::Options {
            variants: vec![design.to_owned()],
            max_cells: u64::MAX,
            max_size: "no limit".to_owned(),
            cpu_limit_s: Some(20_000),
            mem_cap_mib: None,
            jobs: 1,
            dry: true,
            record: false,
            kit: o.kit,
            threads: u32::try_from(o.threads).unwrap_or(u32::MAX),
            compare: false,
            extra_sets: Vec::new(),
            period_ps: None,
            stop_after: Some(stop.to_owned()),
            from: None,
            orfs_no_repair: false,
            from_dir: None,
            to: std::collections::BTreeMap::new(),
            after_row: None,
            snapshots: None,
            resume: false,
            front: crate::pulp::pnr::FrontMode::Off,
            front_at: Vec::new(),
            arm: crate::pulp::pnr::Arm::default(),
            margin: crate::pulp::pnr::Margin::Meet,
            flow: crate::pulp::pnr::Flow::Ours,
            keep_steps: keep,
            equiv: None,
            logs: None,
            macro_def: None,
            macro_placer: None,
            timing_steps: Vec::new(),
            buffer_order: crate::pulp::pnr::BufferOrder::Synthesis,
            buffer_order_given: false,
            rtl_trace: None,
            summary: None,
        },
    )
}

/// Runs the command.
///
/// # Errors
/// The flow, the measurement or a limit.
#[allow(
    clippy::disallowed_methods,
    clippy::too_many_lines,
    reason = "a benchmark reports wall time and no result depends on it; one flow per design and point"
)]
pub fn run(root: &Path, o: &Opts) -> Result<()> {
    let limits: Vec<Limits> = match std::fs::read_to_string(root.join(LIMITS)) {
        Ok(t) => toml::from_str::<LimitsFile>(&t).context(LIMITS)?.design,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(e) => return Err(anyhow::Error::new(e).context(format!("cannot read {LIMITS}"))),
    };
    let designs = if o.designs.is_empty() {
        vec![
            "cva6.default".to_owned(),
            "snitch_cluster.minimal".to_owned(),
        ]
    } else {
        o.designs.clone()
    };
    let points: Vec<&str> = if o.points.is_empty() {
        vec!["trial", "committed"]
    } else {
        o.points.iter().map(String::as_str).collect()
    };
    for p in &points {
        if !["trial", "committed"].contains(p) {
            bail!("--point is `trial` or `committed`, not `{p}`");
        }
    }
    let out_dir = o
        .out
        .clone()
        .unwrap_or_else(|| root.join("target/bench/buffered-model"));
    std::fs::create_dir_all(&out_dir)?;
    let mut failed = Vec::new();
    for d in &designs {
        let last_step = if points.contains(&"committed") {
            "global"
        } else {
            "ties"
        };
        let logs = match &o.sweep {
            Some(s) => s.clone(),
            None => run_flow(root, o, d, last_step)?,
        };
        let mut sets = flow_sets(&logs, d)?;
        sets.push("timing.delay_calc=\"correlate\"".to_owned());
        sets.extend(o.set.iter().cloned());
        let scratch = tempfile::tempdir()?;
        for p in &points {
            let (which, step) = if *p == "trial" {
                (Point::Trial, "ties")
            } else {
                (Point::Committed, "global")
            };
            let ck = checkpoint(&logs, d, o.threads, step)?;
            println!("{d} {p}: measuring {}", ck.display());
            let load0 = crate::pulp::host::load_average();
            let started = std::time::Instant::now();
            let clock = || started.elapsed().as_secs_f64();
            let me = sc_kernel::run_at(o.threads, || {
                let host = sc_app::harness_host();
                measure(
                    &sc_cmd_timing::reference::Checkpoint {
                        host: &host,
                        path: &ck,
                        scratch: scratch.path(),
                        sets: &sets,
                    },
                    which,
                    &variants(),
                    !o.no_repair,
                    &clock,
                )
            })
            .map_err(|e| anyhow::anyhow!("{}: {}", e.code().as_str(), e.message))?
            .map_err(|e| anyhow::anyhow!("{}: {}", e.code().as_str(), e.message))?;
            let total = started.elapsed().as_secs_f64();
            let rep = point_report(d, p, &me, total, (load0, crate::pulp::host::load_average()));
            let file = out_dir.join(format!("{d}-{p}.json"));
            std::fs::write(&file, serde_json::to_string_pretty(&rep)? + "\n")?;
            println!("wrote {}", file.display());
            print_summary(&rep);
            if o.set.is_empty() {
                if let Some(l) = limits.iter().find(|l| l.name == *d && l.point == *p) {
                    // The whole buffering stage (trees and repair rounds) is what placement
                    // reads; the trees alone when the repair column was not asked for.
                    let col = if rep.variants_vs_repaired.is_empty() {
                        &rep.variants
                    } else {
                        &rep.variants_vs_repaired
                    };
                    match col.iter().find(|v| v.name == l.variant) {
                        Some(v) => {
                            for m in check(v, l) {
                                failed.push(format!("{d} {p} {}: {m}", l.variant));
                            }
                        }
                        None => failed.push(format!("{d} {p}: no variant {}", l.variant)),
                    }
                } else {
                    println!("{d} {p}: no limits pinned in {LIMITS}");
                }
            } else {
                println!("--set given: the limits are not checked");
            }
        }
    }
    if failed.is_empty() {
        Ok(())
    } else {
        bail!("beyond the limits:\n{}", failed.join("\n"))
    }
}

fn fmt(x: Option<f64>) -> String {
    x.map_or_else(|| "-".to_owned(), |v| format!("{v:.3}"))
}

/// A short table on stdout; the JSON has the rest.
fn print_summary(r: &PointReport) {
    println!(
        "{} {}: {} nets, {} sinks, spacing {} um, {} nets with a tree, {} buffers; load {} -> {}",
        r.design,
        r.point,
        r.nets,
        r.sinks,
        fmt(r.spacing_um),
        r.nets_with_tree,
        r.tree_buffers,
        r.load.0,
        r.load.1
    );
    for v in &r.variants {
        println!(
            "  {:<15} sinks {:>7}  sel p {} r {}  crit rho {} top1 {} top5 {}  endpoints rho {}",
            v.name,
            v.matched_sinks,
            fmt(v.selection.precision),
            fmt(v.selection.recall),
            fmt(v.criticality.rho),
            fmt(v.criticality.top1),
            fmt(v.criticality.top5),
            fmt(v.endpoints.rho),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::report::tests::measurement;
    use super::*;

    fn limits() -> Limits {
        Limits {
            name: "d".into(),
            point: "trial".into(),
            variant: "v".into(),
            rho_min: 0.9,
            median_rel_max: 0.1,
            criticality_rho_min: 0.8,
            top1_min: 0.5,
            top5_min: 0.5,
        }
    }

    /// A report that meets `limits()`: one gated bin and a good ranking.
    fn good() -> VariantReport {
        let (me, model, real) = measurement(0.0);
        let mut r = variant_report(&me, "v", &model, &real);
        r.delay_by_length[0] = BinRow {
            bin: "0-1".into(),
            count: 40,
            median_ps: Some(0.0),
            median_rel: Some(0.01),
            p90_abs_rel: Some(0.05),
            max_abs_rel: Some(0.1),
            rho: Some(0.95),
        };
        r.criticality.rho = Some(0.9);
        r.criticality.top1 = Some(0.9);
        r.criticality.top5 = Some(0.9);
        r
    }

    #[test]
    fn a_report_inside_its_limits_has_no_miss() {
        assert_eq!(check(&good(), &limits()), Vec::<String>::new());
    }

    #[test]
    fn every_limit_is_a_miss_when_it_is_broken() {
        let l = limits();
        let mut r = good();
        r.delay_by_length[0].rho = Some(0.5);
        assert_eq!(check(&r, &l).len(), 1, "rho");
        let mut r = good();
        r.delay_by_length[0].median_rel = Some(-0.5);
        assert_eq!(check(&r, &l).len(), 1, "median error");
        let mut r = good();
        r.criticality.rho = Some(0.1);
        assert_eq!(check(&r, &l).len(), 1, "criticality rho");
        let mut r = good();
        r.criticality.top1 = None;
        assert_eq!(check(&r, &l).len(), 1, "top 1 %");
        let mut r = good();
        r.criticality.top5 = Some(0.1);
        assert_eq!(check(&r, &l).len(), 1, "top 5 %");
    }

    #[test]
    fn a_gate_with_no_bin_to_check_is_a_miss() {
        let mut r = good();
        r.delay_by_length[0].count = 3;
        let miss = check(&r, &limits());
        assert_eq!(miss.len(), 1, "{miss:?}");
        assert!(miss[0].contains("vacuous"), "{miss:?}");
    }

    #[test]
    fn a_bin_below_the_count_is_not_gated() {
        let mut r = good();
        r.delay_by_fanout[1] = BinRow {
            count: MIN_COUNT - 1,
            rho: Some(-1.0),
            ..r.delay_by_length[0].clone()
        };
        assert_eq!(check(&r, &limits()), Vec::<String>::new());
    }
}
