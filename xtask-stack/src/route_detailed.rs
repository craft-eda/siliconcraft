//! `cargo xtask bench route-detailed`: our `route.detailed` against `OpenROAD`'s
//! `detailed_route` on the same placed DEF, both counted by `OpenROAD`'s checker.
//!
//! Each side routes the DEF from placement, ours with `route.global`, `route.detailed` and
//! `io.write_def`, `OpenROAD` with the platform setup of `fastroute.tcl`, `global_route` and
//! `detailed_route` (only its first iteration, `-droute_end_iter 0`, unless `--reference-full`),
//! back to back at `--threads`, under the measurement of
//! `ref-pnr` (wall time, CPU time, peak memory). Then `drt::check_drc` reads each routed DEF, tile
//! by tile (`drc_tiles`), because its report holds at most 10000 markers per type: a tile at the cap
//! is cut into four, a marker counts in the tile of its lower-left corner. `--thread-counts` routes ours again at each
//! count and compares the digests of the DEF. Per design `<name>/iterations.tsv` holds our
//! repair per iteration (violations by rule kind of our checker, wire, vias, windows, ripped nets)
//! and the reference's violations per iteration from its log. `--no-reference-route` skips the
//! reference's routing (its checker still reads our DEF); `--no-our-route` skips ours and
//! routes and checks only the reference, for a DEF whose result of ours is known (ours is
//! deterministic). Not part of CI (needs
//! `nix develop .#ref` unless `--ours-only`).

#![allow(
    clippy::cast_precision_loss,
    clippy::many_single_char_names,
    reason = "times and counts in a report"
)]

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde_json::json;

use crate::corpus::step_text;
use crate::place_eval::{platform_files, route_grid, sha256_hex};
use crate::pulp::kit::Kit;

/// The command line of `bench route-detailed`.
#[allow(
    clippy::struct_excessive_bools,
    reason = "the switches of one command line"
)]
pub(crate) struct Options {
    /// The placements: `NAME=FILE` or `FILE`.
    pub defs: Vec<String>,
    pub kit: Kit,
    pub threads: u32,
    /// Further thread counts of our side, for the digest.
    pub thread_counts: Vec<u32>,
    /// `NAME=VALUE` knobs for `sc`.
    pub sets: Vec<String>,
    /// Skip `OpenROAD`.
    pub ours_only: bool,
    /// Run `OpenROAD`'s detailed routing to its end, not only its first iteration.
    pub reference_full: bool,
    /// Skip `OpenROAD`'s routing; its checker still reads our DEF.
    pub no_reference_route: bool,
    /// Skip our router; only `OpenROAD` routes and its DEF is checked.
    pub no_our_route: bool,
    /// `OpenROAD` routes on the guides of our `route.global` (`read_guides` of the file of
    /// `io.write_guides`) instead of its own `global_route`.
    pub our_guides: bool,
    /// The wall time in seconds that one run of our router may take.
    pub timeout_s: u64,
    pub out: Option<PathBuf>,
}

fn flow(
    sclibs: &[PathBuf],
    def: &Path,
    g: &crate::place_eval::RouteGrid,
    routed: &str,
    guides: &str,
) -> Result<String> {
    let mut t = step_text(
        "load",
        "lib.load",
        &json!({"corner": "tt", "sclib": sclibs.iter().map(|p| p.to_string_lossy()).collect::<Vec<_>>()}),
    )?;
    t += &step_text(
        "def",
        "io.read_placed_def",
        &json!({"def": def.to_string_lossy()}),
    )?;
    t += &step_text(
        "global",
        "route.global",
        &json!({"tile_um": g.tile_um, "min_layer": g.min_layer, "max_layer": g.max_layer}),
    )?;
    t += &step_text("write_guides", "io.write_guides", &json!({"out": guides}))?;
    t += &step_text("detailed", "route.detailed", &json!({}))?;
    t += &step_text(
        "write",
        "io.write_def",
        // The path form of the special vias: the reference refuses the `+ VIA` statement of a
        // special net, which a placement with a power grid has.
        &json!({"out": routed, "def_version": "5.8", "special_via_form": "path"}),
    )?;
    Ok(t)
}

/// The reference route of one DEF: up to the first iteration, or to the end with `full`.
#[allow(clippy::too_many_arguments, reason = "the inputs of one reference run")]
fn route_tcl(
    platform: &Path,
    lefs: &[PathBuf],
    def: &Path,
    g: &crate::place_eval::RouteGrid,
    threads: u32,
    out: &Path,
    adjustment: f64,
    full: bool,
    guides: Option<&Path>,
) -> String {
    let mut t = String::new();
    for l in lefs {
        let _ = writeln!(t, "read_lef {{{}}}", l.display());
    }
    let p = platform.display();
    let _ = write!(
        t,
        "read_def {{{def}}}\n\
         set_thread_count {threads}\n\
         if {{[llength [[ord::get_db_block] getTrackGrids]] == 0}} {{ source {{{p}/make_tracks.tcl}} }}\n\
         set ::env(MIN_ROUTING_LAYER) {min}\n\
         set ::env(MIN_CLK_ROUTING_LAYER) {min}\n\
         set ::env(MAX_ROUTING_LAYER) {max}\n\
         set ::env(ROUTING_LAYER_ADJUSTMENT) {adjustment}\n\
         source {{{p}/fastroute.tcl}}\n\
         {route}\n\
         set t0 [clock milliseconds]\n\
         detailed_route {end}-verbose 1\n\
         puts \"sc-bench detailed_route_ms [expr {{[clock milliseconds] - $t0}}]\"\n\
         write_def {{{out}}}\n\
         exit\n",
        def = def.display(),
        min = g.min_layer,
        max = g.max_layer,
        out = out.display(),
        end = if full { "" } else { "-droute_end_iter 0 " },
        route = guides.map_or_else(
            || "global_route -allow_congestion".to_owned(),
            |g| format!("read_guides {{{}}}", g.display()),
        ),
    );
    t
}

/// Our repair per iteration from the metrics of a run: one line per iteration.
fn our_iterations(mx: &[crate::place::ispd::Row]) -> String {
    let mut by: BTreeMap<u32, BTreeMap<String, f64>> = BTreeMap::new();
    for (name, iter, v) in mx {
        if let (Some(i), Some(n)) = (iter, name.strip_prefix("route.detailed.repair.")) {
            by.entry(*i).or_default().insert(n.to_owned(), *v);
        }
    }
    let fixed = [
        "violations",
        "wire_dbu",
        "vias",
        "windows",
        "colours",
        "ripped",
        "failed_searches",
        "refused_work",
        "clips_run",
        "refused",
        "pops",
        "busy_ns",
    ];
    let mut out = String::from(
        "side\titeration\tviolations\twire_um\tvias\twindows\tcolours\tripped\tfailed\trefused\tpops\trules\n",
    );
    for (i, m) in by {
        let get = |k: &str| m.get(k).copied().unwrap_or(0.0);
        let rules: Vec<String> = m
            .iter()
            .filter(|(k, _)| !fixed.contains(&k.as_str()))
            .map(|(k, v)| format!("{k}={v:.0}"))
            .collect();
        let _ = writeln!(
            out,
            "sc\t{i}\t{:.0}\t{:.0}\t{:.0}\t{:.0}\t{:.0}\t{:.0}\t{:.0}\t{:.0}\t{:.0}\t{}",
            get("violations"),
            get("wire_dbu") / 1000.0,
            get("vias"),
            get("windows"),
            get("colours"),
            get("ripped"),
            get("failed_searches"),
            get("refused"),
            get("pops"),
            rules.join(" "),
        );
    }
    out
}

/// The reference's violations per iteration and its final wire and vias, from its log.
fn reference_iterations(log: &str) -> String {
    let mut out = String::new();
    let mut k = 0;
    for line in log.lines() {
        if let Some(v) = line.split("Number of violations =").nth(1) {
            let _ = writeln!(out, "openroad\t{k}\t{}", v.trim().trim_end_matches('.'));
            k += 1;
        }
    }
    for key in ["Total wire length =", "Total number of vias ="] {
        if let Some(v) = log.lines().rev().find_map(|l| l.split(key).nth(1)) {
            let _ = writeln!(out, "openroad\t{key}\t{}", v.trim());
        }
    }
    out
}

/// The wall time in seconds that a tool run may take unless the command line says otherwise.
pub(crate) const TOOL_TIMEOUT_S: u64 = 7200;

pub(crate) fn run_tool(
    work: &Path,
    name: &str,
    argv: &[String],
) -> Result<(crate::pulp::proctree::Measured, String)> {
    run_tool_within(work, name, argv, TOOL_TIMEOUT_S)
}

/// `run_tool` with a wall limit of `timeout_s` seconds.
pub(crate) fn run_tool_within(
    work: &Path,
    name: &str,
    argv: &[String],
    timeout_s: u64,
) -> Result<(crate::pulp::proctree::Measured, String)> {
    let exe = std::env::current_exe().context("the xtask binary")?;
    let (m, log) = crate::ref_pnr::measure(&exe, work, work, name, timeout_s, 64, argv)?;
    if m.exit_code != Some(0) {
        bail!("{name} failed ({m:?}):\n{}", crate::ref_pnr::tail(&log, 40));
    }
    let text = std::fs::read_to_string(&log).unwrap_or_default();
    Ok((m, text))
}

pub(crate) fn openroad(
    bin: &Path,
    work: &Path,
    name: &str,
    tcl: &str,
) -> Result<(crate::pulp::proctree::Measured, String)> {
    let file = work.join(format!("{name}.tcl"));
    std::fs::write(&file, tcl)?;
    run_tool(
        work,
        name,
        &[
            bin.display().to_string(),
            "-no_init".to_owned(),
            "-no_splash".to_owned(),
            "-exit".to_owned(),
            file.display().to_string(),
        ],
    )
}

/// The wall time of the step `detailed` from the stream of a run: from the end of the step
/// before it to its end, in milliseconds.
fn step_wall_ms(path: &Path) -> f64 {
    let text = std::fs::read_to_string(path).unwrap_or_default();
    let (mut before, mut end) = (0.0, 0.0);
    for line in text.lines() {
        let Ok(v) = serde_json::from_str::<serde_json::Value>(line) else {
            continue;
        };
        if v["kind"] != "step_end" {
            continue;
        }
        let t = v["t_ms"].as_f64().unwrap_or(0.0);
        if v["step"] == "detailed" {
            end = t;
        } else if end == 0.0 {
            before = t;
        }
    }
    end - before
}

/// The repair rounds of the detailed step from `phases.json` (the recorder of `Live::phase`):
/// CPU time over wall time times threads, and the share of the wall time with one thread busy.
/// The whole-run efficiency is the other column; the phases are the ones the repair opens.
fn repair_phases(run: &Path, threads: u32) -> (f64, f64) {
    const REPAIR: [&str; 9] = [
        "rip",
        "edit",
        "repair",
        "check",
        "best",
        "clips",
        "rebuild",
        "compact",
        "repair_build",
    ];
    let Ok(text) = std::fs::read_to_string(run.join("phases.json")) else {
        return (0.0, 0.0);
    };
    let Ok(v) = serde_json::from_str::<serde_json::Value>(&text) else {
        return (0.0, 0.0);
    };
    let (mut wall, mut cpu, mut one) = (0.0, 0.0, 0.0);
    for p in v["phases"].as_array().map_or(&[][..], Vec::as_slice) {
        let path = p["path"].as_str().unwrap_or("");
        if p["step"] == "detailed" && REPAIR.contains(&path) {
            wall += p["wall_s"].as_f64().unwrap_or(0.0);
            cpu += p["cpu_s"].as_f64().unwrap_or(0.0);
            one += p["one_thread_s"].as_f64().unwrap_or(0.0);
        }
    }
    (
        cpu / (wall.max(1e-9) * f64::from(threads)),
        one / wall.max(1e-9),
    )
}

/// The detail column of a checked DEF: the counts of the comparison with our checker and the
/// confirmed reference markers per kind, as JSON.
pub(crate) fn detail(c: &crate::drc_compare::Compared) -> String {
    let mut j = c.detail();
    j["kinds"] = json!(crate::drc_tiles::per_kind(&c.confirmed));
    j.to_string()
}

/// The options that exclude each other: our router is skipped, so nothing may ask for its
/// result.
fn check_options(o: &Options) -> Result<()> {
    if !o.no_our_route {
        return Ok(());
    }
    if o.no_reference_route || o.ours_only {
        bail!(
            "`--no-our-route` leaves nothing to run with `--no-reference-route` or `--ours-only`"
        );
    }
    if o.our_guides {
        bail!("`--no-our-route` and `--our-guides` exclude each other: the guides are ours");
    }
    if !o.thread_counts.is_empty() || !o.sets.is_empty() {
        bail!("`--no-our-route` leaves no run of ours for `--thread-count` or `--set`");
    }
    Ok(())
}

/// Runs the comparison.
///
/// # Errors
/// A bad option, a missing tool or input, or a run that fails.
#[allow(
    clippy::too_many_lines,
    reason = "the two sides and the report in order"
)]
pub(crate) fn run(root: &Path, o: &Options) -> Result<()> {
    check_options(o)?;
    let Some(grid) = route_grid(o.kit) else {
        bail!("the kit has no routing grid (`route_tile_um` in bench/reference/synth.toml)");
    };
    let sc = crate::ref_designs::sc_binary(root)?;
    let kit = crate::pulp::kit::prepare(root, o.kit, &sc)?;
    let list = crate::place_eval::placements(&o.defs)?;
    let stamp = crate::place_eval::now_stamp();
    let dir = o
        .out
        .clone()
        .unwrap_or_else(|| root.join("out/route-detailed").join(stamp));
    let mut report = String::from(
        "design\tside\tthreads\twall_s\tcpu_s\trss_mib\tload\tviolations\tdetail\tdigest\n",
    );
    for p in &list {
        let work = std::path::absolute(dir.join(&p.name))?;
        std::fs::create_dir_all(&work)?;
        let def = std::path::absolute(&p.def)?;
        let mut digest = None;
        let mut counts_at = o.thread_counts.clone();
        if o.no_our_route {
            counts_at.clear();
        } else if !counts_at.contains(&o.threads) {
            counts_at.insert(0, o.threads);
        }
        for &t in &counts_at {
            let routed = format!("sc-{t}.def");
            let file = work.join(format!("sc-{t}.toml"));
            std::fs::write(
                &file,
                flow(&kit.sclibs, &def, &grid, &routed, &format!("sc-{t}.guide"))?,
            )?;
            let mut argv = vec![
                sc.display().to_string(),
                "run".to_owned(),
                file.display().to_string(),
                "--color".to_owned(),
                "never".to_owned(),
                "--run-dir".to_owned(),
                format!("run-{t}"),
                "--set".to_owned(),
                format!("run.threads={t}"),
            ];
            for s in &o.sets {
                argv.push("--set".to_owned());
                argv.push(s.clone());
            }
            let load = crate::pulp::load_average();
            let (m, _) = run_tool_within(&work, &format!("sc-{t}"), &argv, o.timeout_s)?;
            let bytes = std::fs::read(work.join(&routed))?;
            let d = sha256_hex(&bytes);
            if let Some(first) = &digest
                && *first != d
            {
                bail!("{}: the DEF at {t} threads differs from the first", p.name);
            }
            digest = Some(d.clone());
            let mx = crate::place::ispd::metrics(&work.join(format!("run-{t}")))?;
            if t == o.threads {
                std::fs::write(work.join("iterations.tsv"), our_iterations(&mx))?;
            }
            let get = |n: &str| mx.iter().find(|x| x.0 == n).map_or(0.0, |x| x.2);
            let step_ms = step_wall_ms(&work.join(format!("run-{t}")).join("stream.jsonl"));
            let (rep_eff, rep_one) = repair_phases(&work.join(format!("run-{t}")), t);
            let detail = format!(
                "detailed_ms={step_ms:.0} opens={} ours={} wire_um={:.0} vias={} windows={} colours={} run_efficiency={:.2} repair_efficiency={:.2} repair_one_busy={:.2}",
                get("route.detailed.opens"),
                get("route.detailed.violations"),
                get("route.detailed.wire_dbu") / 1000.0,
                get("route.detailed.vias"),
                get("route.detailed.windows"),
                get("route.detailed.colours"),
                m.cpu_s / (m.wall_s.max(1e-9) * f64::from(t)),
                rep_eff,
                rep_one,
            );
            let _ = writeln!(
                report,
                "{}\tsc\t{t}\t{:.1}\t{:.1}\t{}\t{load}\t\t{detail}\t{}",
                p.name,
                m.wall_s,
                m.cpu_s,
                m.max_rss_kib / 1024,
                &d[..12],
            );
        }
        if o.ours_only {
            continue;
        }
        let bin = crate::reference::binary("OpenROAD", "SC_OPENROAD", "bin/openroad")?;
        let orfs = std::env::var_os("SC_ORFS")
            .map(PathBuf::from)
            .context("SC_ORFS is not set (run inside `nix develop .#ref`)")?;
        let (platform, lefs) = platform_files(o.kit);
        let pdir = orfs.join("flow/platforms").join(platform);
        let lefs: Vec<PathBuf> = lefs.iter().map(|l| pdir.join(l)).collect();
        // `fastroute.tcl` of a platform that reads it: the value of its `config.mk`.
        let adjustment = std::fs::read_to_string(pdir.join("config.mk"))?
            .lines()
            .find_map(|l| {
                let rest = l.strip_prefix("export ROUTING_LAYER_ADJUSTMENT")?;
                rest.trim()
                    .trim_start_matches("?=")
                    .trim()
                    .parse::<f64>()
                    .ok()
            })
            .unwrap_or(0.0);
        let sc_def = work.join(format!("sc-{}.def", o.threads));
        let liberty = kit
            .libertys
            .first()
            .context("the kit has no Liberty file")?;
        let compare = |def: &Path, name: &str| {
            crate::drc_compare::compare_def(&bin, &lefs, liberty, def, o.threads, &work, name)
        };
        let ours = if o.no_our_route {
            None
        } else {
            let c = compare(&sc_def, "check-sc")?;
            let d = detail(&c);
            Some((c, d))
        };
        if o.no_reference_route {
            if let Some((ours, ours_detail)) = &ours {
                let _ = writeln!(
                    report,
                    "{}\tsc by openroad\t{}\t\t\t\t\t{}\t{ours_detail}\t",
                    p.name,
                    o.threads,
                    ours.confirmed.len(),
                );
            }
            continue;
        }
        let or_def = work.join("or.def");
        let load = crate::pulp::load_average();
        let (m, log) = openroad(
            &bin,
            &work,
            "or-route",
            &route_tcl(
                &pdir,
                &lefs,
                &def,
                &grid,
                o.threads,
                &or_def,
                adjustment,
                o.reference_full,
                o.our_guides
                    .then(|| work.join(format!("sc-{}.guide", o.threads)))
                    .as_deref(),
            ),
        )?;
        let mut its = std::fs::read_to_string(work.join("iterations.tsv")).unwrap_or_default();
        its += &reference_iterations(&log);
        std::fs::write(work.join("iterations.tsv"), its)?;
        let iter0 = log
            .lines()
            .find_map(|l| l.split("Number of violations =").nth(1))
            .map_or("?", |v| v.trim().trim_end_matches('.'))
            .to_owned();
        let drt_ms = log
            .lines()
            .find_map(|l| l.split("sc-bench detailed_route_ms").nth(1))
            .map_or("?", str::trim)
            .to_owned();
        let theirs = compare(&or_def, "check-or")?;
        let _ = writeln!(
            report,
            "{}\topenroad\t{}\t{:.1}\t{:.1}\t{}\t{load}\t{}\titer0={iter0} detailed_route_ms={drt_ms} {}\t",
            p.name,
            o.threads,
            m.wall_s,
            m.cpu_s,
            m.max_rss_kib / 1024,
            theirs.confirmed.len(),
            detail(&theirs),
        );
        if let Some((ours, ours_detail)) = &ours {
            let _ = writeln!(
                report,
                "{}\tsc by openroad\t{}\t\t\t\t\t{}\t{ours_detail}\t",
                p.name,
                o.threads,
                ours.confirmed.len(),
            );
        }
    }
    print!("{report}");
    std::fs::create_dir_all(&dir)?;
    std::fs::write(dir.join("report.tsv"), report)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn options() -> Options {
        Options {
            defs: vec![],
            kit: Kit::Sky130,
            threads: 4,
            thread_counts: vec![],
            sets: vec![],
            ours_only: false,
            reference_full: false,
            no_reference_route: false,
            no_our_route: true,
            our_guides: false,
            timeout_s: TOOL_TIMEOUT_S,
            out: None,
        }
    }

    #[test]
    fn no_our_route_alone_is_valid() {
        assert!(check_options(&options()).is_ok());
    }

    #[test]
    fn no_our_route_excludes_options_that_need_our_router() {
        for (name, edit) in [
            (
                "no-reference-route",
                (|o: &mut Options| o.no_reference_route = true) as fn(&mut Options),
            ),
            ("ours-only", |o| o.ours_only = true),
            ("our-guides", |o| o.our_guides = true),
            ("thread-count", |o| o.thread_counts = vec![2]),
            ("set", |o| o.sets = vec!["a=1".to_owned()]),
        ] {
            let mut o = options();
            edit(&mut o);
            let e = check_options(&o).unwrap_err().to_string();
            assert!(e.contains("--no-our-route"), "{name}: {e}");
        }
    }
}
