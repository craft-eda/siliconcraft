//! `cargo xtask timer-table`: the setup slack of the timer with the wire estimate from the
//! extraction tables and the stored global route, judged against the extraction.
//!
//! The command reads the checkpoint of a design right after its first detailed route (the
//! global route it was made from is stored in it) and times it in process with `sc-timing`:
//!
//! - `est`: the estimate of the timer today (no table);
//! - `table`: the estimate of the tables with the estimated network of each net of the route
//!   (`sc_app::wire_table`);
//! - `trees`: the same tables with no network, every net the Steiner tree of the timer priced
//!   by the tiles (the form of a net with no valid global route);
//! - the truth: the extraction (`sc_extract`) stored as the parasitics of the data nets. The
//!   nets of the clock tree stay on the estimate in every row, unless `--clock` also gives them
//!   the table.
//!
//! No value of the estimate is fitted on the design. It prints, per row, the mean, rms and
//! worst error of the setup slack of every endpoint against the truth (the error is the row
//! minus the truth), and the worst slack of the row. With `--bench` it prints the time and the
//! peak resident set of a full build and of an incremental update after a number of moved
//! cells, at each thread count, for the rows `est` and `table`. Not part of CI.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use anyhow::{Context, Result, anyhow};
use clap::Args;
use sc_app::wire_table;
use sc_core::geom::Point;
use sc_core::id::{InstId, LayerId, NetId};
use sc_db::{Db, DesignPlacement, PlaceStatus};
use sc_kernel::Job;
use sc_route::groute::{GROUTE, Groute};
use sc_timing::para::TableWire;
use sc_timing::{El, Estimator, Scenario, Timer};

use crate::timing::bench::knobs;

/// The options of the command.
#[derive(Args, Debug)]
pub struct Options {
    /// The checkpoint of the routed design before the extraction (`droute.sckpt`).
    #[arg(long)]
    pub checkpoint: PathBuf,
    /// The `OpenRCX` rules file.
    #[arg(long)]
    pub rules: PathBuf,
    /// Also give the nets of the clock tree the table (they stay on the estimate otherwise).
    #[arg(long)]
    pub clock: bool,
    /// The threads of the judgement.
    #[arg(long, default_value = "8")]
    pub threads: usize,
    /// The per-endpoint slack table to write (est, table, trees, truth).
    #[arg(long)]
    pub out: Option<PathBuf>,
    /// Measure the time and memory of a full build and of an incremental update at these
    /// thread counts, for the estimate and the table.
    #[arg(long, value_delimiter = ',')]
    pub bench: Vec<usize>,
    /// The instances moved by the incremental update: every N-th.
    #[arg(long, default_value = "200")]
    pub move_every: usize,
}

/// kiB of `key` in `/proc/self/status`.
fn status_kib(key: &str) -> u64 {
    std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|t| {
            t.lines()
                .find_map(|l| l.strip_prefix(key))
                .and_then(|v| v.split_whitespace().next().and_then(|v| v.parse().ok()))
        })
        .unwrap_or(0)
}

/// Sets the peak resident set to the current one (Linux).
fn reset_peak() {
    let _ = std::fs::write("/proc/self/clear_refs", "5");
}

fn load_average() -> String {
    std::fs::read_to_string("/proc/loadavg")
        .map(|t| t.split_whitespace().take(3).collect::<Vec<_>>().join(" "))
        .unwrap_or_default()
}

fn load(checkpoint: &Path) -> Result<(Db, tempfile::TempDir)> {
    let scratch = tempfile::tempdir()?;
    let (db, _) = sc_db::checkpoint::read(
        checkpoint,
        scratch.path(),
        &sc_app::sections::section_registry(),
    )
    .map_err(|e| anyhow!("{e}"))?;
    Ok((db, scratch))
}

/// The timer on the committed placement of `db` with the estimate `table`, and its estimator.
fn timer_with(db: &Db, table: Option<Arc<TableWire>>, job: &Job) -> Result<(Timer, Estimator)> {
    let tk = knobs(&["timing.clocks=propagated".to_owned()])?;
    let wk = sc_timing::WireKnobs::default();
    let snap = db.snapshot();
    let mut para = Estimator::new();
    para.set_table(table);
    let (t, _) = Timer::from_db(
        db,
        &DesignPlacement::of(db.id(), &snap),
        &mut para,
        &tk,
        &wk,
        job,
    )
    .map_err(|e| anyhow!("{}", e.message))?;
    Ok((t, para))
}

/// The setup slack of every timed endpoint.
fn slacks(t: &mut Timer) -> Result<Vec<(usize, f64)>> {
    t.endpoint_slacks(Scenario::WORST, El::Late)
        .map_err(|e| anyhow!("{}", e.message))
}

/// Mean error, rms error and worst slack of `row` against `truth`, over their common endpoints.
fn judge(row: &[(usize, f64)], truth: &[(usize, f64)]) -> (usize, f64, f64, f64) {
    let t: BTreeMap<usize, f64> = truth.iter().copied().collect();
    let (mut n, mut sum, mut sq) = (0_usize, 0.0, 0.0);
    for (e, s) in row {
        if let Some(r) = t.get(e) {
            let d = s - r;
            n += 1;
            sum += d;
            sq += d * d;
        }
    }
    #[allow(clippy::cast_precision_loss, reason = "a count")]
    let n_f = n.max(1) as f64;
    let wns = row.iter().map(|r| r.1).fold(f64::INFINITY, f64::min);
    (n, sum / n_f, (sq / n_f).sqrt(), wns)
}

/// The setup slack of the extraction of the data nets: the parasitics of the design are the
/// extraction of every net that is not in `clock_nets`.
fn truth_of(
    o: &Options,
    rules: &sc_rcx_rules::Rules,
    clock_nets: &BTreeSet<NetId>,
    job: &Job,
) -> Result<Vec<(usize, f64)>> {
    let (mut db, _scratch) = load(&o.checkpoint)?;
    let snap = db.snapshot();
    let d = &snap.design;
    let g = d.ext::<Groute>(&GROUTE).context("no global route")?;
    let inp = wire_table::inputs(&snap, g, rules, job).map_err(|e| anyhow!("{e}"))?;
    let metal_of = |l: LayerId| inp.metal_of_layer.get(l.index()).copied().flatten();
    let (nets, _diags) =
        sc_extract::extract(&snap, rules, &metal_of, job).map_err(|e| anyhow!("{}", e.message))?;
    let rc_corner = d
        .corners
        .first()
        .map(|c| c.rc.clone())
        .context("the design has no corner")?;
    let data: Vec<_> = nets
        .into_iter()
        .filter(|(n, _)| !clock_nets.contains(n))
        .collect();
    println!("extracted data nets: {}", data.len());
    let mut t = db.begin();
    t.set_parasitics(&rc_corner, data)
        .map_err(|e| anyhow!("{e:?}"))?;
    let _ = t.commit("extract");
    let (mut timer, _para) = timer_with(&db, None, job)?;
    slacks(&mut timer)
}

/// Writes the slack of every endpoint of every row.
fn write_table(
    path: &PathBuf,
    rows: &[(&str, &[(usize, f64)])],
    truth: &[(usize, f64)],
) -> Result<()> {
    let mut text = String::from("endpoint");
    for (name, _) in rows {
        text.push('\t');
        text.push_str(name);
    }
    text.push_str("\ttruth\n");
    let maps: Vec<BTreeMap<usize, f64>> = rows
        .iter()
        .map(|(_, r)| r.iter().copied().collect())
        .collect();
    for (i, s) in truth {
        text.push_str(&i.to_string());
        for m in &maps {
            let _ = write!(text, "\t{}", m.get(i).copied().unwrap_or(f64::NAN));
        }
        let _ = writeln!(text, "\t{s}");
    }
    std::fs::write(path, text)?;
    Ok(())
}

/// Runs the command.
///
/// # Errors
/// An unreadable file, a checkpoint without a global route, a failure of the timer.
pub fn run(o: &Options) -> Result<()> {
    let job = Job::default();
    let (db, _scratch) = load(&o.checkpoint)?;
    let snap = db.snapshot();
    let d = &snap.design;
    let bytes = std::fs::read(&o.rules)?;
    let (rules, _) = sc_rcx_rules::read(&bytes, &o.rules.display().to_string())
        .map_err(|e| anyhow!("rules: {e:?}"))?;
    let clock_nets: BTreeSet<NetId> = sc_ctree::ClockTreeRecord::of(d)
        .map(sc_ctree::ClockTreeRecord::clock_nets)
        .unwrap_or_default()
        .into_iter()
        .collect();
    println!("{} clock nets, {} nets", clock_nets.len(), d.nets.len());
    let table = sc_kernel::pool::run_at(o.threads, || {
        wire_table::table(&snap, Some(&rules), o.clock, &job)
    })
    .map_err(|e| anyhow!("{}", e.message))?
    .map_err(|e| anyhow!("{e}"))?;
    println!("estimated networks: {}", table.network_count());
    let trees = Arc::new(table.trees_only());
    let mut rows: Vec<(&str, Vec<(usize, f64)>)> = Vec::new();
    for (name, tbl) in [
        ("est", None),
        ("table", Some(Arc::clone(&table))),
        ("trees", Some(trees)),
    ] {
        let (mut t, _para) = timer_with(&db, tbl, &job)?;
        rows.push((name, slacks(&mut t)?));
    }
    let truth = truth_of(o, &rules, &clock_nets, &job)?;
    let (_, _, _, truth_wns) = judge(&truth, &truth);
    println!(
        "endpoints {}, truth WNS {truth_wns:.1} ps, load {}",
        truth.len(),
        load_average()
    );
    for (name, row) in &rows {
        let (n, mean, rms, wns) = judge(row, &truth);
        println!(
            "  {name:6} mean err {mean:+8.1} ps  rms {rms:7.1} ps  WNS {wns:8.1} (truth {truth_wns:.1})  n {n}"
        );
    }
    if let Some(p) = &o.out {
        let view: Vec<(&str, &[(usize, f64)])> =
            rows.iter().map(|(n, r)| (*n, r.as_slice())).collect();
        write_table(p, &view, &truth)?;
    }
    for &threads in &o.bench {
        for (name, tbl) in [("est", None), ("table", Some(Arc::clone(&table)))] {
            bench_row(o, name, tbl, threads, &job)?;
        }
    }
    Ok(())
}

#[allow(
    clippy::disallowed_methods,
    reason = "wall time is what the command measures"
)]
/// The time and the peak memory of a full build and of an incremental update at `threads`.
fn bench_row(
    opts: &Options,
    name: &str,
    table: Option<Arc<TableWire>>,
    threads: usize,
    job: &Job,
) -> Result<()> {
    let (mut db, _scratch) = load(&opts.checkpoint)?;
    let load0 = load_average();
    reset_peak();
    let rss0 = status_kib("VmRSS:");
    let started = Instant::now();
    let (mut timer, mut para) = sc_kernel::pool::run_at(threads, || -> Result<_> {
        let (mut timer, p) = timer_with(&db, table, job)?;
        slacks(&mut timer)?;
        Ok((timer, p))
    })
    .map_err(|e| anyhow!("{}", e.message))??;
    let build = started.elapsed().as_secs_f64();
    let peak_build = status_kib("VmHWM:").saturating_sub(rss0) / 1024;
    // The incremental update: every N-th placed instance moves by 2 um.
    let moved = {
        let snap = db.snapshot();
        let design = &snap.design;
        let mut ids = Vec::new();
        for index in 0..design.insts.len() {
            if *design.insts.alive.get(index)
                && (index as usize).is_multiple_of(opts.move_every.max(1))
            {
                ids.push(InstId::new(index));
            }
        }
        let mut tx = db.begin();
        let mut count = 0;
        for id in ids {
            let (x, y) = (
                *tx.design().insts.x.get(id.raw()),
                *tx.design().insts.y.get(id.raw()),
            );
            let orient = *tx.design().insts.orient.get(id.raw());
            if *tx.design().insts.status.get(id.raw()) != PlaceStatus::Placed {
                continue;
            }
            tx.place(id, Point { x: x + 2_000, y }, orient, PlaceStatus::Placed)
                .map_err(|e| anyhow!("{e:?}"))?;
            count += 1;
        }
        let _ = tx.commit("move");
        count
    };
    reset_peak();
    let rss1 = status_kib("VmRSS:");
    let started_sync = Instant::now();
    sc_kernel::pool::run_at(threads, || -> Result<()> {
        let snap = db.snapshot();
        timer
            .sync(&db, &DesignPlacement::of(db.id(), &snap), &mut para, job)
            .map_err(|e| anyhow!("{}", e.message))?;
        slacks(&mut timer)?;
        Ok(())
    })
    .map_err(|e| anyhow!("{}", e.message))??;
    let sync = started_sync.elapsed().as_secs_f64();
    let peak_sync = status_kib("VmHWM:").saturating_sub(rss1) / 1024;
    println!(
        "bench {name:6} threads {threads:2}: build {build:7.2} s (peak +{peak_build} MiB), update of {moved} moved cells {sync:6.2} s (peak +{peak_sync} MiB), load before {load0}"
    );
    Ok(())
}
