//! `cargo xtask bench cts-attr`: the clock tree of a checkpoint, built and measured, in one table.
//!
//! `sc` (release) loads the checkpoint (a design placed and legal, before the clock trees) and
//! runs `cts.build`, `cts.refine` (left out with `--no-refine`) and `cts.report`, then reads the
//! register clock latencies with `timing.clock_latency`. With `--repair` it also sets the I/O
//! latency and runs the setup and the hold repair of `opt.repair_timing`. The table has the
//! skew and the tracking error, the latency (smallest, median, largest), the buffers and area
//! by role, the latency of the latest sink of each clock split by the role of the buffers on its
//! way, the worst clock slew, the wall time, CPU time and peak memory of the clock tree steps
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
         kv build.area_um2 [dict get $b area_um2]\n",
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
             set s [opt.repair_timing -legalize_changed -label timing_cts]\n\
             set h [opt.repair_timing -legalize_changed -mode hold -label timing_hold]\n\
             puts \"SETUP [dict get $s start] END [dict get $s end]\"\n\
             puts \"HOLD [dict get $h start] END [dict get $h end]\"\n",
        );
    }
    s
}

/// Reads the lines of [`script`] from the log of the run.
pub(crate) fn parse(log: &str) -> Result<Table> {
    let mut t = Table::default();
    let mut lat: Vec<f64> = Vec::new();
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
    let (m, log) = crate::ref_pnr::measure(exe, work, work, name, limits.0, limits.1, &cmdline)?;
    let log_text = std::fs::read_to_string(&log).unwrap_or_default();
    if m.exit_code != Some(0) {
        bail!(
            "sc run {name} failed ({m:?}); log {}:\n{}",
            log.display(),
            crate::ref_pnr::tail(&log, 40)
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
    crate::ref_pnr::check_mem_cap(mem_cap_gib, crate::ref_pnr::mem_available_kib()?)?;
    let threads = o.threads.unwrap_or_else(crate::pulp::physical_cores);
    let config_text = std::fs::read_to_string(root.join(crate::ref_synth::CONFIG))
        .with_context(|| crate::ref_synth::CONFIG.to_owned())?;
    let cts = crate::pulp::kit::cts_kit(&config_text, o.kit)?
        .context("the kit has no clock tree data (`cts_cells`)")?;
    let sc = crate::ref_designs::sc_binary(root)?;
    let exe = std::env::current_exe().context("the xtask binary")?;
    let args = knob_args(&cts, &o.set, threads);
    let work = root
        .join("out/cts-attr")
        .join(crate::place_eval::now_stamp());
    std::fs::create_dir_all(&work)?;
    let limits = (timeout_s, mem_cap_gib);
    let load_start = one_minute(&crate::pulp::load_average());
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
    t.load_end = one_minute(&crate::pulp::load_average());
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
            "opt.repair_timing",
        ] {
            assert!(full.contains(want), "{want}");
        }
        let plain = script(ck, false, false, true);
        assert!(!plain.contains("cts.refine") && !plain.contains("opt.repair_timing"));
    }
}
