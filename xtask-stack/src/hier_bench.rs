//! `cargo xtask hier-bench`: the measurements of the hierarchy browser on a checkpoint.
//!
//! In process (the code of this workspace), on the checkpoint and on a generated hierarchy of 111 111
//! nodes: the build of the hierarchy index (with its trigram index) and new filter patterns (a glob
//! and fuzzy ones), at each thread count, with their wall time, CPU time, efficiency, the share of
//! time with one thread busy, the bytes of the strings and the trigram index and the bytes each
//! fuzzy pattern keeps in the cache of the filter; on the checkpoint also the raster levels over
//! the world of its tile pyramid (the first vector level, the base of the coverage pyramid) and
//! the build of the coverage pyramid with its entries and bytes. Over the route:
//! for each thread count, `siliconcraft serve` of the base build (the `--base` program, main) and of the head
//! build (`--sc`) in alternating order (base first in even runs, head first in odd ones, at least
//! five runs; the median, the least and the most are printed), each answering the
//! requests both serve (the top object and the placement tiles of levels 0 to 2); the head also
//! the hierarchy requests (the index and a colouring by depth, the hierarchy tiles of levels 0 to
//! 3, a recolouring with a tile of level 0). Each step reports its wall time, the CPU time of the
//! server, its parallel efficiency (CPU over wall times threads) and the share of its wall time
//! with at most one thread busy (sampled from the scheduler statistics of the threads), and the
//! resident set of the server after it. Runs wait until the load average is below `--max-load`;
//! the load is printed with each run. Linux only (`/proc`).

#![allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "times, bytes and counts for display"
)]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use clap::Args;
use serde_json::{Value, json};

/// `cargo xtask hier-bench` arguments.
#[derive(Args, Debug)]
pub struct Options {
    /// The checkpoint (with a recorded hierarchy).
    #[arg(long, value_name = "FILE")]
    checkpoint: PathBuf,
    /// The `siliconcraft` program of the head (this branch).
    #[arg(long, value_name = "FILE")]
    sc: PathBuf,
    /// The `siliconcraft` program of the base (main), run back to back with the head on the requests both
    /// serve. Without it only the head is measured.
    #[arg(long, value_name = "FILE")]
    base: Option<PathBuf>,
    /// The thread counts, comma separated.
    #[arg(long, value_delimiter = ',', default_value = "1,8")]
    threads: Vec<usize>,
    /// Runs of each program at each thread count, in alternating order; the median, the least and
    /// the most are reported. At least 5.
    #[arg(long, default_value_t = 5)]
    runs: usize,
    /// A run starts only while the load average of one minute is below this.
    #[arg(long, default_value_t = 20.0)]
    max_load: f64,
    /// Skip the measurements over the route (the in-process ones only).
    #[arg(long)]
    in_process_only: bool,
}

/// One measured step.
#[derive(Clone, Copy, Debug, Default)]
struct Step {
    wall: f64,
    cpu: f64,
    one: f64,
}

impl Step {
    fn eff(self, threads: usize) -> f64 {
        if self.wall > 0.0 {
            self.cpu / (self.wall * threads as f64)
        } else {
            0.0
        }
    }
}

fn load1() -> f64 {
    std::fs::read_to_string("/proc/loadavg")
        .ok()
        .and_then(|t| t.split_whitespace().next()?.parse().ok())
        .unwrap_or(0.0)
}

fn wait_for_quiet(max: f64) {
    let mut said = false;
    while load1() >= max {
        if !said {
            eprintln!(
                "waiting for the load average to fall below {max} (now {:.1})",
                load1()
            );
            said = true;
        }
        std::thread::sleep(Duration::from_secs(5));
    }
}

/// The CPU time of each thread of `pid` in ns (`/proc/<pid>/task/*/schedstat`).
fn task_cpu(pid: u32) -> BTreeMap<String, u64> {
    let mut out = BTreeMap::new();
    let Ok(dir) = std::fs::read_dir(format!("/proc/{pid}/task")) else {
        return out;
    };
    for e in dir.flatten() {
        let p = e.path().join("schedstat");
        if let Some(ns) = std::fs::read_to_string(&p)
            .ok()
            .and_then(|t| t.split_whitespace().next()?.parse().ok())
        {
            out.insert(e.file_name().to_string_lossy().into_owned(), ns);
        }
    }
    out
}

fn status_kib(pid: u32, key: &str) -> u64 {
    std::fs::read_to_string(format!("/proc/{pid}/status"))
        .ok()
        .and_then(|t| {
            t.lines()
                .find_map(|l| l.strip_prefix(key))?
                .split_whitespace()
                .next()?
                .parse()
                .ok()
        })
        .unwrap_or(0)
}

/// Runs `f` while a thread samples the threads of `pid` every `every`: the wall time, the CPU
/// time of `pid` and the share of samples with at most one thread busy.
fn timed<R>(pid: u32, every: Duration, f: impl FnOnce() -> Result<R>) -> Result<(Step, R)> {
    let done = AtomicBool::new(false);
    let sample = || {
        let (mut one, mut n) = (0u32, 0u32);
        let mut prev = task_cpu(pid);
        #[allow(clippy::disallowed_methods, reason = "a measured wall time")]
        let mut last = Instant::now();
        while !done.load(Ordering::SeqCst) {
            std::thread::sleep(every);
            let cur = task_cpu(pid);
            #[allow(clippy::disallowed_methods, reason = "a measured wall time")]
            let now = Instant::now();
            let dt = now.duration_since(last).as_nanos() as f64;
            let busy = cur
                .iter()
                .filter(|(k, v)| (**v).saturating_sub(*prev.get(*k).unwrap_or(v)) as f64 > 0.5 * dt)
                .count();
            if busy <= 1 {
                one += 1;
            }
            n += 1;
            prev = cur;
            last = now;
        }
        if n == 0 {
            1.0
        } else {
            f64::from(one) / f64::from(n)
        }
    };
    #[allow(
        clippy::disallowed_methods,
        reason = "one sampler thread of a measurement, joined before its number is read"
    )]
    std::thread::scope(|s| {
        let sampler = s.spawn(sample);
        let c0: u64 = task_cpu(pid).values().sum();
        #[allow(clippy::disallowed_methods, reason = "a measured wall time")]
        let t0 = Instant::now();
        let r = f();
        let wall = t0.elapsed().as_secs_f64();
        done.store(true, Ordering::SeqCst);
        let one = sampler.join().unwrap_or(1.0);
        let c1: u64 = task_cpu(pid).values().sum();
        Ok((
            Step {
                wall,
                cpu: c1.saturating_sub(c0) as f64 / 1e9,
                one,
            },
            r?,
        ))
    })
}

/// A running `siliconcraft serve`.
struct Server {
    child: std::process::Child,
    target: sc_tiles::http::Target,
    cid: String,
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Starts `siliconcraft serve` in the run directory `run`. The directory is kept from run to run of one
/// program (the server reuses its tile pyramid there); only the files of the session go.
fn serve(sc: &Path, checkpoint: &Path, threads: usize, run: &Path) -> Result<Server> {
    for f in ["session.json", "session.sock", "session.lock"] {
        let _ = std::fs::remove_file(run.join(f));
    }
    std::fs::create_dir_all(run)?;
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(run, std::fs::Permissions::from_mode(0o700))?;
    }
    let child = Command::new(sc)
        .arg("serve")
        .arg("--run")
        .arg(run)
        .arg("--threads")
        .arg(threads.to_string())
        .arg(checkpoint)
        .env("RAYON_NUM_THREADS", threads.to_string())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .with_context(|| format!("cannot start {}", sc.display()))?;
    let info = run.join("session.json");
    for _ in 0..6000 {
        if let Ok(text) = std::fs::read_to_string(&info)
            && let Ok(v) = serde_json::from_str::<Value>(&text)
        {
            let sock = v["socket"].as_str().unwrap_or("session.sock");
            let cid = v["content_id"].as_str().unwrap_or_default().to_owned();
            let target = sc_tiles::http::Target::Unix(run.join(sock));
            if sc_tiles::http::Conn::connect(&target).is_ok() {
                return Ok(Server { child, target, cid });
            }
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    bail!("{} did not come up in 10 minutes", sc.display());
}

fn get(c: &mut sc_tiles::http::Conn, path: &str) -> Result<sc_tiles::http::Reply> {
    c.get(path).with_context(|| format!("GET {path}"))
}

fn post(c: &mut sc_tiles::http::Conn, path: &str, body: &Value) -> Result<Value> {
    let r = c
        .post(path, body.to_string().as_bytes())
        .with_context(|| format!("POST {path}"))?;
    if r.status != 200 {
        bail!(
            "POST {path}: {} {}",
            r.status,
            String::from_utf8_lossy(&r.body)
        );
    }
    Ok(serde_json::from_slice(&r.body)?)
}

/// The steps of one run of a server, by name, and its memory.
type RunOut = (BTreeMap<&'static str, Step>, BTreeMap<&'static str, u64>);

fn run_server(sc: &Path, o: &Options, threads: usize, head: bool) -> Result<RunOut> {
    wait_for_quiet(o.max_load);
    let run =
        std::env::temp_dir().join(format!("hier-bench-{}", if head { "head" } else { "base" }));
    let s = serve(sc, &o.checkpoint, threads, &run)?;
    std::thread::sleep(Duration::from_secs(2));
    let pid = s.child.id();
    let cid = s.cid.clone();
    let mut c = sc_tiles::http::Conn::connect(&s.target)?;
    let mut steps = BTreeMap::new();
    let mut mem = BTreeMap::new();
    mem.insert("rss idle", status_kib(pid, "VmRSS:"));
    let fast = Duration::from_millis(2);
    // The requests both builds serve: the top object, then the placement tiles of levels 0 to 2.
    let (top, _) = timed(pid, fast, || {
        post(&mut c, &format!("/v1/{cid}/cmd/design.object"), &json!({}))
    })?;
    let (tiles, ()) = timed(pid, Duration::from_millis(20), || {
        for z in 0..3u32 {
            for x in 0..(1u32 << z) {
                for y in 0..(1u32 << z) {
                    get(&mut c, &format!("/v1/t/{cid}/p/{z}/{x}/{y}"))?;
                }
            }
        }
        Ok(())
    })?;
    steps.insert("shared: top object", top);
    steps.insert("shared: placement tiles z0 to z2", tiles);
    mem.insert("rss after shared", status_kib(pid, "VmRSS:"));
    if head {
        let colour = format!("/v1/{cid}/cmd/view.colour");
        let (st, out) = timed(pid, fast, || {
            post(&mut c, &colour, &json!({"op": "depth", "depth": 1}))
        })?;
        steps.insert("index and colour", st);
        mem.insert("rss after index", status_kib(pid, "VmRSS:"));
        let digest = out["digest"].as_str().unwrap_or_default().to_owned();
        let (st, _) = timed(pid, fast, || {
            post(
                &mut c,
                &format!("/v1/{cid}/cmd/design.find"),
                &json!({"kind": "hier_node", "name": "*stage*", "count": true}),
            )
        })?;
        steps.insert("filter, new pattern", st);
        let (st, _) = timed(pid, fast, || {
            post(
                &mut c,
                &format!("/v1/{cid}/cmd/design.find"),
                &json!({"kind": "hier_node", "name": "exst", "match": "fuzzy", "limit": 50}),
            )
        })?;
        steps.insert("filter, fuzzy new pattern", st);
        for z in 0..4u32 {
            let name: &'static str = [
                "hier tiles z0",
                "hier tiles z1",
                "hier tiles z2",
                "hier tiles z3",
            ][z as usize];
            let (st, ()) = timed(
                pid,
                if z == 0 {
                    fast
                } else {
                    Duration::from_millis(20)
                },
                || {
                    for x in 0..(1u32 << z) {
                        for y in 0..(1u32 << z) {
                            let r = get(&mut c, &format!("/v1/t/{cid}/hier-{digest}/{z}/{x}/{y}"))?;
                            if r.status != 200 && r.status != 204 {
                                bail!("hier tile {z}/{x}/{y}: {}", r.status);
                            }
                        }
                    }
                    Ok(())
                },
            )?;
            steps.insert(name, st);
        }
        mem.insert("rss after tiles", status_kib(pid, "VmRSS:"));
        let (st, ()) = timed(pid, fast, || {
            let out = post(&mut c, &colour, &json!({"op": "depth", "depth": 2}))?;
            let d = out["digest"].as_str().unwrap_or_default();
            get(&mut c, &format!("/v1/t/{cid}/hier-{d}/0/0/0"))?;
            Ok(())
        })?;
        steps.insert("recolour and tile z0", st);
    }
    mem.insert("rss end", status_kib(pid, "VmRSS:"));
    mem.insert("peak rss", status_kib(pid, "VmHWM:"));
    drop(s);
    Ok((steps, mem))
}

fn median(mut v: Vec<f64>) -> f64 {
    v.sort_by(f64::total_cmp);
    v.get(v.len() / 2).copied().unwrap_or(0.0)
}

fn median_runs(runs: &[RunOut]) -> RunOut {
    let mut steps = BTreeMap::new();
    let mut mem = BTreeMap::new();
    if let Some((s0, m0)) = runs.first() {
        for k in s0.keys() {
            let pick = |f: fn(&Step) -> f64| median(runs.iter().map(|r| f(&r.0[k])).collect());
            steps.insert(
                *k,
                Step {
                    wall: pick(|s| s.wall),
                    cpu: pick(|s| s.cpu),
                    one: pick(|s| s.one),
                },
            );
        }
        for k in m0.keys() {
            mem.insert(
                *k,
                median(runs.iter().map(|r| r.1[k] as f64).collect()) as u64,
            );
        }
    }
    (steps, mem)
}

/// The least and the most of `f` of step `k` over `runs`.
fn spread(runs: &[RunOut], k: &str, f: fn(&Step) -> f64) -> (f64, f64) {
    runs.iter()
        .filter_map(|r| r.0.get(k).map(f))
        .fold((f64::INFINITY, f64::NEG_INFINITY), |(a, b), v| {
            (a.min(v), b.max(v))
        })
}

fn print_run(label: &str, threads: usize, runs: &[RunOut]) {
    let r = median_runs(runs);
    println!("\n{label}, {threads} thread(s), {} runs:", runs.len());
    println!(
        "| step | wall ms, median (least to most) | CPU ms, median (least to most) | efficiency | one thread busy |"
    );
    println!("|---|---|---|---|---|");
    for (k, s) in &r.0 {
        let (w0, w1) = spread(runs, k, |s| s.wall);
        let (c0, c1) = spread(runs, k, |s| s.cpu);
        println!(
            "| {k} | {:.1} ({:.1} to {:.1}) | {:.1} ({:.1} to {:.1}) | {:.2} | {:.0}% |",
            s.wall * 1e3,
            w0 * 1e3,
            w1 * 1e3,
            s.cpu * 1e3,
            c0 * 1e3,
            c1 * 1e3,
            s.eff(threads),
            s.one * 100.0
        );
    }
    for (k, v) in &r.1 {
        println!("{k}: {:.0} MB", *v as f64 / 1024.0);
    }
}

/// A flattened design whose hierarchy has `fanout` children per node over `levels` levels below
/// the top (`fanout = 10`, `levels = 5`: 111 111 nodes), with names in the style of a processor
/// (`gen_lane[3].stage_i`); the modules hold no cells.
fn generated(levels: usize, fanout: usize) -> Result<sc_db::Db> {
    let words = ["core", "lane", "stage", "unit", "reg"];
    let mut db = sc_db::Db::new();
    let mut t = db.begin();
    let mods: Vec<_> = (0..=levels)
        .map(|l| t.add_module(&format!("{}_{l}", words[l % words.len()])))
        .collect();
    t.set_top(Some(mods[0]))
        .map_err(|e| anyhow::anyhow!("{e:?}"))?;
    for l in 0..levels {
        for i in 0..fanout {
            let name = format!(
                "gen_{}[{i}].{}_i",
                words[l % words.len()],
                words[(l + 1) % words.len()]
            );
            t.add_inst(
                sc_db::ROOT_SCOPE,
                &name,
                mods[l],
                sc_db::MasterRef::Module(mods[l + 1]),
            )
            .map_err(|e| anyhow::anyhow!("{e:?}"))?;
        }
    }
    let _ = t.commit("generated");
    let mut t = db.begin();
    sc_db::flatten(&mut t).map_err(|e| anyhow::anyhow!("{e:?}"))?;
    let _ = t.commit("flat");
    Ok(db)
}

/// The in-process measurements of `design` (named `what`) at `threads`: the index, its trigram
/// index and string table, a glob and fuzzy patterns of the filter. Each step gives its wall time, CPU time,
/// efficiency and the share of time with at most one thread busy.
fn in_process(what: &str, design: &sc_db::Design, threads: usize) -> Result<()> {
    let pid = std::process::id();
    let every = Duration::from_millis(2);
    sc_kernel::run_at(threads, || -> Result<()> {
        let rss0 = status_kib(pid, "VmRSS:");
        let (s_index, h) = timed(pid, every, || {
            sc_cmd_view::hier::HierIndex::build(design).map_err(|d| anyhow::anyhow!(d.message))
        })?;
        let rss_index = status_kib(pid, "VmRSS:");
        let mut rows: Vec<(String, Step)> =
            vec![("hierarchy index (with its trigrams)".into(), s_index)];
        let (s_glob, n_glob) = timed(pid, every, || {
            Ok(h.matched(sc_cmd_view::inspect::Mode::Glob, "*stage*")
                .list
                .len())
        })?;
        rows.push((format!("filter glob `*stage*` ({n_glob} matches)"), s_glob));
        for pat in ["exst", "stg3", "lane", "gen_unit", "g"] {
            let (s, (n, bytes)) = timed(pid, every, || {
                let m = h.matched(sc_cmd_view::inspect::Mode::Fuzzy, pat);
                Ok((m.list.len(), m.bytes()))
            })?;
            rows.push((
                format!("filter fuzzy `{pat}` ({n} matches, {bytes} bytes kept)"),
                s,
            ));
        }
        // The raster levels and the pyramid over the world of the tile pyramid of the design.
        let mut levels = None;
        if !h.cells().is_empty() {
            let world = sc_tiles::build(
                design,
                &mut std::io::sink(),
                &sc_tiles::BuildOptions::default(),
            )
            .map_err(|e| anyhow::anyhow!("{e:?}"))?
            .world;
            let (s_levels, vector_from) = timed(pid, every, || {
                h.vector_from(&world)
                    .map_err(|d| anyhow::anyhow!(d.message))
            })?;
            rows.push(("raster levels (cells per tile)".into(), s_levels));
            let rss_before = status_kib(pid, "VmRSS:");
            let (s_cover, cover) = timed(pid, every, || {
                h.cover(&world).map_err(|d| anyhow::anyhow!(d.message))
            })?;
            rows.push(("coverage pyramid".into(), s_cover));
            let base = vector_from
                .checked_sub(1)
                .map(|f| sc_cmd_view::hier::cover::Far::base(h.cells(), &world, f));
            levels = Some((
                world,
                vector_from,
                base,
                cover.as_ref().map_or(0, |c| c.entries()),
                cover.as_ref().map_or(0, |c| c.bytes()),
                status_kib(pid, "VmRSS:").saturating_sub(rss_before),
            ));
        }
        println!(
            "\nin process, {what}, {threads} thread(s), {} nodes:",
            h.len()
        );
        println!("| step | wall ms | CPU ms | efficiency | one thread busy |");
        println!("|---|---|---|---|---|");
        for (k, s) in &rows {
            println!(
                "| {k} | {:.1} | {:.1} | {:.2} | {:.0}% |",
                s.wall * 1e3,
                s.cpu * 1e3,
                s.eff(threads),
                s.one * 100.0
            );
        }
        println!(
            "index: {:.0} MB of RSS; strings {} bytes; trigram index {} bytes",
            rss_index.saturating_sub(rss0) as f64 / 1024.0,
            h.string_bytes(),
            h.trigram_bytes()
        );
        if let Some((w, vector_from, base, entries, bytes, rss)) = levels {
            println!(
                "world 2^{} DBU, levels 0 to {}; vector levels from {vector_from}; pyramid base {}; \
                 {} cells, {entries} entries ({:.2} a cell), {bytes} bytes ({:.0} a cell), \
                 {:.0} MB of RSS",
                w.log2_side,
                w.zmax,
                base.map_or_else(|| "none".to_owned(), |b| b.to_string()),
                h.cells().len(),
                entries as f64 / h.cells().len().max(1) as f64,
                bytes as f64 / h.cells().len().max(1) as f64,
                rss as f64 / 1024.0
            );
        }
        Ok(())
    })
    .map_err(|d| anyhow::anyhow!(d.message))?
}

/// Runs the measurements.
///
/// # Errors
/// A program that does not start or answer, a checkpoint that does not load, a host without
/// `/proc`.
pub fn run(o: &Options) -> Result<()> {
    if !Path::new("/proc/loadavg").exists() {
        bail!("hier-bench reads /proc: run it on Linux");
    }
    if o.threads.is_empty() || o.runs < 5 {
        bail!("give at least one thread count and 5 runs");
    }
    println!(
        "checkpoint {}, load average {:.1}",
        o.checkpoint.display(),
        load1()
    );
    {
        let scratch = tempfile::tempdir()?;
        let (db, _) = sc_db::checkpoint::read(
            &o.checkpoint,
            scratch.path(),
            &sc_app::sections::section_registry(),
        )
        .map_err(|e| anyhow::anyhow!("{e}"))?;
        let snap = db.snapshot();
        for &t in &o.threads {
            wait_for_quiet(o.max_load);
            in_process("checkpoint", &snap.design, t)?;
        }
        // A hierarchy large enough to matter for the filter: 111 111 nodes.
        let db = generated(5, 10)?;
        let snap = db.snapshot();
        for &t in &o.threads {
            wait_for_quiet(o.max_load);
            in_process("generated hierarchy", &snap.design, t)?;
        }
    }
    if o.in_process_only {
        return Ok(());
    }
    for &t in &o.threads {
        let mut head_runs = Vec::new();
        let mut base_runs = Vec::new();
        // The order alternates (base, head, head, base, ...), so caches, the clock and the trend
        // of the load favour neither.
        for i in 0..o.runs {
            let base_first = i % 2 == 0;
            if base_first && let Some(b) = &o.base {
                base_runs.push(run_server(b, o, t, false)?);
            }
            head_runs.push(run_server(&o.sc, o, t, true)?);
            if !base_first && let Some(b) = &o.base {
                base_runs.push(run_server(b, o, t, false)?);
            }
        }
        println!("\nload average after the runs: {:.1}", load1());
        if !base_runs.is_empty() {
            print_run("base", t, &base_runs);
        }
        print_run("head", t, &head_runs);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_median_of_runs_is_taken_per_step() {
        let run = |w: f64| -> RunOut {
            (
                BTreeMap::from([(
                    "a",
                    Step {
                        wall: w,
                        cpu: 2.0 * w,
                        one: 0.5,
                    },
                )]),
                BTreeMap::from([("rss", (w * 100.0) as u64)]),
            )
        };
        let m = median_runs(&[run(3.0), run(1.0), run(2.0)]);
        assert!((m.0["a"].wall - 2.0).abs() < 1e-12);
        assert!((m.0["a"].cpu - 4.0).abs() < 1e-12);
        assert_eq!(m.1["rss"], 200);
        assert!((m.0["a"].eff(2) - 1.0).abs() < 1e-12);
    }
}
