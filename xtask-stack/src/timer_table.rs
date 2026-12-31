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
    /// Also the row `pattern`: every net routed by the pattern router of the estimate on the
    /// grid of the stored route (the stored routes are not read), the occupancy from those routes.
    #[arg(long)]
    pub pattern: bool,
    /// The drop test: drop the networks of the nets whose row is not a multiple of N, move
    /// nothing, and report the change of the slack (0 is off).
    #[arg(long, default_value = "0")]
    pub drop_every: u32,
    /// Split the capacitance and resistance per net into length, rate and resistance, for the
    /// tree form against the network form against the extraction.
    #[arg(long)]
    pub split: bool,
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
    let nets = extract_all(&snap, rules, job)?;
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

/// Runs `f` on `threads` threads; the text of its error.
fn in_pool<T: Send>(threads: usize, f: impl FnOnce() -> Result<T, String> + Send) -> Result<T> {
    sc_kernel::pool::run_at(threads, f)
        .map_err(|e| anyhow!("{}", e.message))?
        .map_err(|e| anyhow!("{e}"))
}

/// The extraction of every net of the design.
fn extract_all(
    snap: &sc_db::Snapshot,
    rules: &sc_rcx_rules::Rules,
    job: &Job,
) -> Result<Vec<(NetId, sc_db::RcNet)>> {
    let g = snap
        .design
        .ext::<Groute>(&GROUTE)
        .context("no global route")?;
    let inp = wire_table::inputs(snap, g, rules, job).map_err(|e| anyhow!("{e}"))?;
    let metal_of = |l: LayerId| inp.metal_of_layer.get(l.index()).copied().flatten();
    let (nets, _diags) =
        sc_extract::extract(snap, rules, &metal_of, job).map_err(|e| anyhow!("{}", e.message))?;
    Ok(nets)
}

/// The sums of one net in the three forms.
struct Split {
    net: u32,
    ext: (f64, f64),
    network: (f64, f64, f64),
    tree: (f64, f64, f64),
}

/// The capacitance (fF), resistance (kOhm) and length (um) of the Steiner tree of `pts` priced
/// by `table`: the wire of its edges and a stack for each pin and each bend.
fn tree_sums(table: &TableWire, pts: &[(Point, u32)], lut: &sc_steiner::Lut) -> (f64, f64, f64) {
    let tree = sc_steiner::steiner(pts, &sc_steiner::SteinerKnobs::min_length(), lut);
    let via = table.tree_unit().via;
    let (mut cap, mut res, mut len) = (0.0, 0.0, 0.0);
    res += via.pin[0] * f64::from(u32::try_from(pts.len()).unwrap_or(0));
    for &(from, to) in &tree.edges {
        let (p, q) = (tree.nodes[from as usize], tree.nodes[to as usize]);
        let (r, c) = table.edge(p, q);
        res += r;
        cap += c;
        len += (f64::from(p.x - q.x).abs() + f64::from(p.y - q.y).abs()) / 1000.0;
        if p.x != q.x && p.y != q.y {
            res += via.bend;
        }
    }
    (cap, res, len)
}

fn ratio(a: f64, b: f64) -> f64 {
    if b > 0.0 { a / b } else { f64::NAN }
}

/// Prints the sums of `rows` over the nets of `name`.
fn print_split(name: &str, rows: &[&Split]) {
    let sum = |f: &dyn Fn(&Split) -> f64| rows.iter().map(|r| f(r)).sum::<f64>();
    let (c_ext, r_ext) = (sum(&|r| r.ext.0), sum(&|r| r.ext.1));
    let (c_net, r_net, l_net) = (
        sum(&|r| r.network.0),
        sum(&|r| r.network.1),
        sum(&|r| r.network.2),
    );
    let (c_tre, r_tre, l_tre) = (sum(&|r| r.tree.0), sum(&|r| r.tree.1), sum(&|r| r.tree.2));
    println!(
        "split {name}: {} nets; length tree/network {:.3}; rate fF/um tree {:.4} network {:.4} (tree/network {:.3}); C tree/ext {:.3} network/ext {:.3} tree/network {:.3}; R tree/ext {:.3} network/ext {:.3} tree/network {:.3}",
        rows.len(),
        ratio(l_tre, l_net),
        ratio(c_tre, l_tre),
        ratio(c_net, l_net),
        ratio(ratio(c_tre, l_tre), ratio(c_net, l_net)),
        ratio(c_tre, c_ext),
        ratio(c_net, c_ext),
        ratio(c_tre, c_net),
        ratio(r_tre, r_ext),
        ratio(r_net, r_ext),
        ratio(r_tre, r_net),
    );
}

/// The split of the capacitance, resistance and length of the nets of the stored route, and the
/// same over the nets the drop test takes (`every`).
fn split(
    snap: &sc_db::Snapshot,
    rules: &sc_rcx_rules::Rules,
    clock_nets: &BTreeSet<NetId>,
    table: &TableWire,
    every: u32,
    job: &Job,
) -> Result<()> {
    let d = &snap.design;
    let g = d.ext::<Groute>(&GROUTE).context("no global route")?;
    let inp = wire_table::inputs(snap, g, rules, job).map_err(|e| anyhow!("{e}"))?;
    let field = inp.field();
    let pins = wire_table::pins_of(d);
    let pins_fn = |net: u32, out: &mut Vec<(i64, i64)>| {
        out.extend(pins[net as usize].iter().map(|p| (p.x, p.y)));
    };
    let nets = sc_route::wire_network::net_parasitics_pins(g, &inp.rg, &field, &pins_fn)
        .map_err(|e| anyhow!("{}", e.message))?;
    let ext: BTreeMap<NetId, (f64, f64)> = extract_all(snap, rules, job)?
        .iter()
        .map(|(n, rc)| (*n, (rc.gnd.iter().sum(), rc.res.iter().map(|r| r.2).sum())))
        .collect();
    let lut = sc_steiner::Lut::load().map_err(|e| anyhow!("{}", e.message))?;
    let mut rows = Vec::new();
    for np in nets {
        let id = NetId::new(np.rc.net);
        let at = &pins[np.rc.net as usize];
        let Some(&e) = ext.get(&id) else { continue };
        if clock_nets.contains(&id) || at.len() < 2 {
            continue;
        }
        let pts: Vec<(Point, u32)> = at
            .iter()
            .enumerate()
            .filter_map(|(k, p)| {
                Some((
                    Point {
                        x: i32::try_from(p.x).ok()?,
                        y: i32::try_from(p.y).ok()?,
                    },
                    u32::try_from(k).ok()?,
                ))
            })
            .collect();
        rows.push(Split {
            net: np.rc.net,
            ext: e,
            network: (np.rc.c_ff, np.rc.r_kohm, np.rc.len_um.iter().sum()),
            tree: tree_sums(table, &pts, lut),
        });
    }
    let all: Vec<&Split> = rows.iter().collect();
    print_split("all data nets", &all);
    if every > 0 {
        let some: Vec<&Split> = rows.iter().filter(|r| r.net % every == 0).collect();
        print_split(&format!("every {every}th net (the drop test)"), &some);
    }
    Ok(())
}

/// The drop test: the networks of the nets whose row is a multiple of `every` are dropped, and
/// nothing moves; the table gives them its tree, a source routes them again.
fn drop_test(
    db: &Db,
    arms: &[(&str, Option<Arc<TableWire>>)],
    rows: &[(&str, Vec<(usize, f64)>)],
    every: u32,
    job: &Job,
) -> Result<()> {
    for (name, tbl) in arms {
        let Some(tbl) = tbl
            .as_ref()
            .filter(|_| *name == "table" || *name == "pattern")
        else {
            continue;
        };
        let full = &rows.iter().find(|r| r.0 == *name).context("row")?.1;
        let dropped = Arc::new(tbl.without_networks(|n| n.raw() % every != 0));
        let (mut t, _p) = timer_with(db, Some(Arc::clone(&dropped)), job)?;
        let after = slacks(&mut t)?;
        let (n, mean, rms, wns) = judge(&after, full);
        let (_, _, _, wns_full) = judge(full, full);
        println!(
            "  drop {name:7} every {every}th net, nothing moved: mean change {mean:+8.2} ps  rms {rms:7.2} ps  WNS {wns_full:.1} -> {wns:.1}  n {n}  {}",
            counts_text(&dropped)
        );
    }
    Ok(())
}

/// How the nets of a table were served.
fn counts_text(t: &TableWire) -> String {
    let c = t.counts();
    let get = |a: &std::sync::atomic::AtomicU64| a.load(std::sync::atomic::Ordering::Relaxed);
    format!(
        "[networks {} routed {} trees {} (failed {})]",
        get(&c.network),
        get(&c.routed),
        get(&c.trees),
        get(&c.failed)
    )
}

/// Runs the command.
///
/// # Errors
/// An unreadable file, a checkpoint without a global route, a failure of the timer.
#[allow(
    clippy::disallowed_methods,
    reason = "wall time is what the command measures"
)]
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
    let g = d.ext::<Groute>(&GROUTE).context("no global route")?;
    let table = in_pool(o.threads, || {
        wire_table::table(&snap, &rules, o.clock, &job)
    })?;
    println!("estimated networks: {}", table.network_count());
    let mut arms: Vec<(&str, Option<Arc<TableWire>>)> = vec![
        ("est", None),
        ("table", Some(Arc::clone(&table))),
        ("trees", Some(Arc::new(table.trees_only()))),
    ];
    if o.pattern {
        let cap = g.grid.capacity.as_ref().context("no capacity inputs")?;
        let t0 = std::time::Instant::now();
        let pt = in_pool(o.threads, || {
            wire_table::pattern_table(&snap, cap, &rules, o.clock, &job)
        })?;
        println!(
            "pattern table: {} networks, made in {:.1} s",
            pt.network_count(),
            t0.elapsed().as_secs_f64()
        );
        arms.push(("pattern", Some(pt)));
    }
    let mut rows: Vec<(&str, Vec<(usize, f64)>)> = Vec::new();
    for (name, tbl) in &arms {
        let (mut t, _para) = timer_with(&db, tbl.clone(), &job)?;
        rows.push((name, slacks(&mut t)?));
    }
    let truth = truth_of(o, &rules, &clock_nets, &job)?;
    let (_, _, _, truth_wns) = judge(&truth, &truth);
    println!(
        "endpoints {}, truth WNS {truth_wns:.1} ps, load {}",
        truth.len(),
        load_average()
    );
    for ((name, row), (_, tbl)) in rows.iter().zip(&arms) {
        let (n, mean, rms, wns) = judge(row, &truth);
        let served = tbl.as_ref().map(|t| counts_text(t)).unwrap_or_default();
        println!(
            "  {name:7} mean err {mean:+8.1} ps  rms {rms:7.1} ps  WNS {wns:8.1} (truth {truth_wns:.1})  n {n}  {served}"
        );
    }
    if let Some(p) = &o.out {
        let view: Vec<(&str, &[(usize, f64)])> =
            rows.iter().map(|(n, r)| (*n, r.as_slice())).collect();
        write_table(p, &view, &truth)?;
    }
    if o.drop_every > 0 {
        drop_test(&db, &arms, &rows, o.drop_every, &job)?;
    }
    if o.split {
        split(&snap, &rules, &clock_nets, &table, o.drop_every, &job)?;
    }
    // The cost of a trial net: the same build with every net routed by the source.
    let mut timed: Vec<(&str, Option<Arc<TableWire>>)> = arms
        .iter()
        .filter(|a| a.0 != "trees")
        .map(|(n, t)| (*n, t.clone()))
        .collect();
    if let Some((_, Some(pt))) = arms.iter().find(|a| a.0 == "pattern") {
        timed.push((
            "pattern-all-routed",
            Some(Arc::new(pt.without_networks(|_| false))),
        ));
    }
    for &threads in &o.bench {
        for (name, tbl) in &timed {
            bench_row(o, name, tbl.clone(), threads, &job)?;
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
