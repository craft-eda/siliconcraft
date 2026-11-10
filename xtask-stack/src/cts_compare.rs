//! `cargo xtask bench cts-compare`: our clock tree against the reference tool's on the same
//! placement, judged by the same external timer.
//!
//! For each pre-CTS placed DEF:
//!
//! 1. `sc` (release) reads the DEF and the SDC (`sc-read`, the cost of reading), then reads
//!    them again and runs `place.legalize scope = illegal` (it provides `legal`; on a legal
//!    placement it moves nothing), `cts.check`, `cts.build`, `cts.refine` (left out with
//!    `--no-refine`) and `io.write_def` (`sc-cts`).
//! 2. `OpenROAD` (`SC_OPENROAD`) reads the same files (`or-read`), then reads them again and runs
//!    `clock_tree_synthesis` with `-sink_clustering_enable` and `-repair_clock_nets` (the
//!    arguments of the pinned flow scripts' CTS stage), then `detailed_placement` and `write_def`
//!    (`or-cts`). See [`OrTree`] for its buffers on each kit.
//! 3. Both trees are timed by the timer inside `OpenROAD` (`OpenSTA`) in propagated mode on its own
//!    placement parasitics (`estimate_parasitics -placement`, the platform `setRC.tcl`): the
//!    arrival and slew of every edge-triggered register clock pin, rise and fall (latency,
//!    global skew, sink slew), `report_clock_skew` (the worst skew of a timed pair, setup and
//!    hold), the setup and hold worst slack and `check_placement`.
//! 4. `sc` adopts both trees (`cts.adopt`, `cts.report`): buffers, inverters, their area and
//!    the clock wire as Steiner trees over each net (one measure for both trees), and checks the
//!    placement (`place.check require = report`). Our timer times both trees too
//!    (`timing.clock_latency` with propagated clocks on the Steiner wire model): latency,
//!    skew and slew at the register clock pins.
//!
//! Every run is measured under the hidden `bench corpus measure` (wall time, CPU time, peak
//! resident set); the cost of the tree is the run minus the reading run. The result file has
//! one row per placement. Needs `nix develop .#ref`. Not part of CI.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use crate::pulp::kit::{CtsKit, Kit};
use crate::pulp::proctree::Measured;

/// The version of the result file.
const SCHEMA_VERSION: u32 = 1;

/// The command line.
pub struct Options {
    pub defs: Vec<String>,
    pub sdc: PathBuf,
    pub kit: Kit,
    pub out: Option<PathBuf>,
    pub threads: Option<u32>,
    pub timeout_s: Option<u64>,
    pub mem_cap_gib: Option<u64>,
    /// Knobs for `cts.build` (`NAME=VALUE`), after the harness knobs.
    pub set: Vec<String>,
    /// Run our side only (no reference tree, no external timing).
    pub ours_only: bool,
    /// Run `cts.refine` after `cts.build`.
    pub refine: bool,
    /// The folder of the generated macro views (`--macros`).
    pub macros: Option<PathBuf>,
}

/// The time and memory of one run.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub(crate) struct Cost {
    pub wall_s: f64,
    pub cpu_s: f64,
    pub peak_kib: u64,
}

impl Cost {
    fn of(m: &Measured) -> Cost {
        Cost {
            wall_s: m.wall_s,
            cpu_s: m.cpu_s,
            peak_kib: m.max_rss_kib.max(m.sampled_peak_kib),
        }
    }
}

/// The figures of the tree of one tool.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub(crate) struct TreeScore {
    /// Register clock pins timed (edge-triggered).
    pub sinks: u64,
    /// Smallest and largest arrival at a register clock pin, rising clock edge, in ns.
    pub latency_min_ns: f64,
    pub latency_max_ns: f64,
    /// Largest minus smallest of those (global skew), rising edge, in ns.
    pub skew_ns: f64,
    /// The same for the falling clock edge (its arrivals are shifted by half the period).
    pub skew_fall_ns: f64,
    /// The median arrival, rising edge, in ns.
    pub latency_median_ns: f64,
    /// The worst skew of a timed register pair (`report_clock_skew -setup`), in ns.
    pub pair_skew_setup_ns: Option<f64>,
    /// The same for hold.
    pub pair_skew_hold_ns: Option<f64>,
    /// Worst setup and hold slack in ns.
    pub wns_setup_ns: Option<f64>,
    pub wns_hold_ns: Option<f64>,
    /// `check_placement` of the reference tool found no violation.
    pub legal_reference: bool,
    /// The largest slew at a register clock pin, either edge, in ns.
    #[serde(default)]
    pub sink_slew_max_ns: f64,
    /// Our timer (propagated clocks, Steiner wires): the smallest, largest and median
    /// latency of the register clock pins at their active edges, rising clock edge, in ns.
    #[serde(default)]
    pub timer_latency_min_ns: f64,
    #[serde(default)]
    pub timer_latency_max_ns: f64,
    #[serde(default)]
    pub timer_latency_median_ns: f64,
    /// Our timer: global skew, rising and falling edge, in ns.
    #[serde(default)]
    pub timer_skew_ns: f64,
    #[serde(default)]
    pub timer_skew_fall_ns: f64,
    /// Our timer: the largest slew at a register clock pin, in ns.
    #[serde(default)]
    pub timer_sink_slew_max_ns: f64,
    /// Buffers and inverters of the clock trees (`cts.adopt` of the written DEF).
    pub repeaters: u64,
    /// Their library area in um^2.
    pub repeater_area_um2: f64,
    /// The clock wire as Steiner trees over the nets of the trees, in um.
    pub clock_wire_um: f64,
    /// Our legality check (`place.check`) found no violation.
    pub legal_ours: bool,
}

/// One placement.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct Row {
    pub name: String,
    pub def: String,
    pub ours: Option<TreeScore>,
    pub reference: Option<TreeScore>,
    /// Reading only, and reading plus the tree, per tool.
    pub ours_read: Cost,
    pub ours_cts: Cost,
    pub reference_read: Option<Cost>,
    pub reference_cts: Option<Cost>,
}

/// The result file.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct ResultFile {
    pub schema_version: u32,
    pub kit: String,
    pub threads: u32,
    pub cells: Vec<String>,
    pub knobs: Vec<String>,
    /// Whether our flow ran `cts.refine`.
    #[serde(default)]
    pub refine: bool,
    pub openroad_version: Option<String>,
    pub load_average_start: String,
    pub load_average_end: String,
    pub rows: Vec<Row>,
}

/// The `[knobs]` table with which `cts.adopt` and `cts.report` read a tree of the kit `cts`.
pub(crate) fn adopt_knobs(cts: &CtsKit) -> Result<String> {
    knobs_text(cts, &[])
}

/// The `[knobs]` table of our flows: the clock tree data of the kit, the wire of the kit and
/// `set`. A `--set cts.max_slew_ps` takes the place of the slew limit of the kit.
fn knobs_text(cts: &CtsKit, set: &[String]) -> Result<String> {
    let w = &cts.wire;
    let mut t = String::from("[knobs]\n");
    let cells: Vec<String> = cts.cells.iter().map(|c| format!("\"{c}\"")).collect();
    let _ = writeln!(t, "\"cts.cells\" = [{}]", cells.join(", "));
    let slew_set = set.iter().any(|s| {
        s.split_once('=')
            .is_some_and(|(k, _)| k.trim() == "cts.max_slew_ps")
    });
    if let (Some(slew), false) = (cts.max_slew_ps, slew_set) {
        let _ = writeln!(t, "\"cts.max_slew_ps\" = {slew:?}");
    }
    let _ = writeln!(t, "\"timing.delay_calc\" = \"correlate\"");
    let _ = writeln!(
        t,
        "\"wire.signal_r_kohm_per_um\" = {:?}",
        w.signal.resistance_kohm_per_um
    );
    let _ = writeln!(
        t,
        "\"wire.signal_c_ff_per_um\" = {:?}",
        w.signal.capacitance_ff_per_um
    );
    let _ = writeln!(
        t,
        "\"wire.clock_r_kohm_per_um\" = {:?}",
        w.clock.resistance_kohm_per_um
    );
    let _ = writeln!(
        t,
        "\"wire.clock_c_ff_per_um\" = {:?}",
        w.clock.capacitance_ff_per_um
    );
    for s in set {
        let (k, v) = s
            .split_once('=')
            .with_context(|| format!("`--set {s}` is not NAME=VALUE"))?;
        let v = v.trim();
        let is_value = v.parse::<f64>().is_ok() || v == "true" || v == "false";
        let v = if is_value {
            v.to_owned()
        } else {
            format!("\"{v}\"")
        };
        let _ = writeln!(t, "\"{}\" = {v}", k.trim());
    }
    t.push('\n');
    Ok(t)
}

/// The steps that read the placement.
pub(crate) fn read_steps(sclibs: &[PathBuf], def: &Path, sdc: &Path) -> Result<String> {
    use crate::corpus::step_text;
    use serde_json::json;
    let sclib: Vec<String> = sclibs.iter().map(|p| p.display().to_string()).collect();
    Ok([
        step_text("load", "lib.load", &json!({"corner": "tt", "sclib": sclib}))?,
        step_text(
            "def",
            "io.read_placed_def",
            &json!({"def": def.display().to_string()}),
        )?,
        step_text(
            "constraints",
            "io.read_sdc",
            &json!({"files": [sdc.display().to_string()]}),
        )?,
    ]
    .join("\n"))
}

/// Our build flow: read, `legal`, check, build, refine (with `refine`), write.
fn build_flow(knobs: &str, read: &str, out_def: &Path, refine: bool) -> Result<String> {
    use crate::corpus::step_text;
    use serde_json::json;
    let mut steps = vec![
        knobs.to_owned(),
        read.to_owned(),
        step_text("legal", "place.legalize", &json!({"scope": "illegal"}))?,
        step_text("check", "cts.check", &json!({}))?,
        step_text("cts", "cts.build", &json!({}))?,
    ];
    if refine {
        steps.push(step_text("refine", "cts.refine", &json!({}))?);
    }
    steps.push(step_text(
        "write",
        "io.write_def",
        &json!({"out": out_def.display().to_string(), "def_version": "5.8", "special_via_form": "path"}),
    )?);
    Ok(steps.join("\n"))
}

/// The flow that times the clock trees of a placement with our timer: propagated clocks on
/// the Steiner wire model.
fn time_flow(knobs: &str, read: &str) -> Result<String> {
    use crate::corpus::step_text;
    use serde_json::json;
    let knobs = knobs.replacen(
        "[knobs]\n",
        "[knobs]\n\"timing.clocks\" = \"propagated\"\n\"timing.wire\" = \"steiner\"\n",
        1,
    );
    Ok([
        knobs,
        read.to_owned(),
        step_text("latency", "timing.clock_latency", &json!({}))?,
    ]
    .join("\n"))
}

/// The figures of `timing.clock_latency` (its printed output): min, max and median latency
/// of the register sinks at their rising edge, the global skew of each edge and the largest
/// sink slew, in ns.
fn timer_figures(text: &str) -> Result<(f64, f64, f64, f64, f64, f64)> {
    let v: serde_json::Value = serde_json::from_str(
        crate::pulp::timing::first_json(text).context("timing.clock_latency output")?,
    )
    .context("timing.clock_latency output is not JSON")?;
    let mut rise = Vec::new();
    let mut fall = Vec::new();
    let mut slew: f64 = 0.0;
    for s in v["sinks"].as_array().context("no sinks")? {
        if s["kind"].as_str() != Some("register") {
            continue;
        }
        let late = |e: &str| s["latency"][e]["late"].as_f64();
        if let (Some(r), Some(f)) = (late("rise"), late("fall")) {
            rise.push(r);
            fall.push(f);
        }
        for e in ["rise", "fall"] {
            slew = slew.max(s["slew"][e]["late"].as_f64().unwrap_or(0.0));
        }
    }
    if rise.is_empty() {
        bail!("our timer timed no register clock pin");
    }
    rise.sort_by(f64::total_cmp);
    fall.sort_by(f64::total_cmp);
    let n = rise.len();
    let ns = |x: f64| x / 1000.0;
    Ok((
        ns(rise[0]),
        ns(rise[n - 1]),
        ns(rise[n / 2]),
        ns(rise[n - 1] - rise[0]),
        ns(fall[n - 1] - fall[0]),
        ns(slew),
    ))
}

/// The flow that adopts a tree and reports it.
pub(crate) fn adopt_flow(knobs: &str, read: &str) -> Result<String> {
    use crate::corpus::step_text;
    use serde_json::json;
    Ok([
        knobs.to_owned(),
        read.to_owned(),
        step_text("legal", "place.check", &json!({"require": "report"}))?,
        step_text("adopt", "cts.adopt", &json!({}))?,
        step_text("report", "cts.report", &json!({}))?,
    ]
    .join("\n"))
}

/// Runs `sc run <flow>` in `work` under `measure`; returns the cost and the log text.
#[allow(clippy::too_many_arguments, reason = "the inputs of one run")]
pub(crate) fn run_sc(
    exe: &Path,
    sc: &Path,
    work: &Path,
    name: &str,
    flow: &str,
    threads: u32,
    limits: (u64, u64),
    print: bool,
) -> Result<(Measured, String)> {
    let flow_file = work.join(format!("{name}.toml"));
    std::fs::write(&flow_file, flow)?;
    let mut argv = vec![
        sc.display().to_string(),
        "run".to_owned(),
        flow_file.display().to_string(),
        "--color".to_owned(),
        "never".to_owned(),
        "--run-dir".to_owned(),
        format!("run-{name}"),
        "--set".to_owned(),
        format!("run.threads={threads}"),
    ];
    if print {
        argv.push("--print-output".to_owned());
    }
    let (m, log) = crate::ref_pnr::measure(exe, work, work, name, limits.0, limits.1, &argv)?;
    let text = std::fs::read_to_string(&log).unwrap_or_default();
    if m.exit_code != Some(0) {
        bail!(
            "sc run {name} failed ({m:?}); log {}:\n{}",
            log.display(),
            crate::ref_pnr::tail(&log, 40)
        );
    }
    std::fs::remove_dir_all(work.join(format!("run-{name}"))).ok();
    Ok((m, text))
}

/// The reading part of a reference script.
fn or_read(files: &OrFiles, def: &Path, sdc: &Path) -> String {
    or_read_io(files, def, sdc, false)
}

/// The Tcl that makes the I/O delays of an SDC refer to virtual clocks, one per real clock
/// (`sc_io_<clock>`, the period of the real clock), by wrapping `set_input_delay` and
/// `set_output_delay` while the file is read. The latency of the virtual clocks is set by
/// [`IO_LATENCY_TCL`] once the real clocks are propagated.
pub(crate) fn io_read_sdc(sdc: &Path) -> String {
    format!(
        r#"set sc_io [dict create]
proc sc_io_args {{cmd list}} {{
  global sc_io
  set out {{}}
  set n [llength $list]
  for {{set i 0}} {{$i < $n}} {{incr i}} {{
    set a [lindex $list $i]
    if {{$a eq "-clock" && $i + 1 < $n}} {{
      incr i
      set clk [lindex [get_clocks [lindex $list $i]] 0]
      set nm [get_name $clk]
      if {{![dict exists $sc_io $nm]}} {{
        create_clock -name sc_io_$nm -period [get_property $clk period]
        dict set sc_io $nm 1
      }}
      lappend out -clock sc_io_$nm
    }} else {{
      lappend out $a
    }}
  }}
  $cmd {{*}}$out
}}
foreach cmd {{set_input_delay set_output_delay}} {{
  rename $cmd sc_orig_$cmd
  proc $cmd {{args}} "sc_io_args sc_orig_$cmd \$args"
}}
read_sdc {sdc}
foreach cmd {{set_input_delay set_output_delay}} {{
  rename $cmd {{}}
  rename sc_orig_$cmd $cmd
}}
"#,
        sdc = sdc.display()
    )
}

/// The Tcl that gives the virtual I/O clocks of [`io_read_sdc`] the median latency of the
/// register clock pins of their real clock (the late rising arrival, the lower middle of an even
/// count: the rule of `timing.set_io_latency`), after the clock tree, with the real clocks
/// propagated and the parasitics read. The virtual clock stays ideal, so the latency is its
/// network latency. A clock with no register pin keeps latency 0. Prints one `SC_IOLAT` line per
/// clock: name, pins, median.
pub(crate) const IO_LATENCY_TCL: &str = r#"foreach nm [dict keys $sc_io] {
  set arr {}
  foreach pin [all_registers -clock [get_clocks $nm] -edge_triggered -clock_pins] {
    set a [get_property $pin arrival_max_rise]
    if {$a ne ""} { lappend arr $a }
  }
  if {[llength $arr] == 0} { puts "SC_IOLAT $nm 0 0"; continue }
  set arr [lsort -real $arr]
  set med [lindex $arr [expr {([llength $arr] - 1) / 2}]]
  puts "SC_IOLAT $nm [llength $arr] $med"
  set_clock_latency $med [get_clocks sc_io_$nm]
}
"#;

/// The reading part of a reference script; with `io` the I/O delays refer to virtual clocks
/// ([`io_read_sdc`]).
fn or_read_io(files: &OrFiles, def: &Path, sdc: &Path, io: bool) -> String {
    let mut t = String::new();
    for l in &files.lefs {
        let _ = writeln!(t, "read_lef {}", l.display());
    }
    for l in &files.libertys {
        let _ = writeln!(t, "read_liberty {}", l.display());
    }
    let _ = writeln!(t, "read_def {}", def.display());
    if io {
        t.push_str(&io_read_sdc(sdc));
    } else {
        let _ = writeln!(t, "read_sdc {}", sdc.display());
    }
    let _ = writeln!(t, "source {}", files.set_rc.display());
    t
}

/// The buffers of the reference tree.
enum OrTree<'a> {
    /// The buffers of our tree (sky130: the adoption measurement of the design page).
    SameCells(&'a [String]),
    /// The tool infers them, as the pinned flow scripts do on a platform with no `CTS_BUF_LIST`
    /// (ASAP7): `scripts/cts.tcl` runs `repair_clock_inverters` and `set_dont_use` first.
    Inferred { dont_use: &'a [String] },
}

/// The reference tree: the clock tree command, legalisation, the DEF.
fn or_cts(files: &OrFiles, def: &Path, sdc: &Path, out: &Path, tree: &OrTree) -> String {
    let mut t = or_read(files, def, sdc);
    match tree {
        OrTree::SameCells(cells) => {
            let _ = writeln!(
                t,
                "clock_tree_synthesis -buf_list {{{}}} -sink_clustering_enable -repair_clock_nets",
                cells.join(" ")
            );
        }
        OrTree::Inferred { dont_use } => {
            t.push_str("repair_clock_inverters\n");
            let _ = writeln!(t, "set_dont_use {{{}}}", dont_use.join(" "));
            t.push_str("clock_tree_synthesis -sink_clustering_enable -repair_clock_nets\n");
        }
    }
    t.push_str("detailed_placement\n");
    let _ = writeln!(t, "write_def {}", out.display());
    t
}

/// The timing of a tree: arrivals at every edge-triggered register clock pin, pair skew,
/// worst slacks and the placement check.
pub(crate) fn or_eval(files: &OrFiles, def: &Path, sdc: &Path, lat: &Path) -> String {
    or_eval_io(files, def, sdc, lat, false)
}

/// The timing script of a tree; with `io` the ports take the median latency of the register
/// pins of the clock they are timed against ([`io_read_sdc`], [`IO_LATENCY_TCL`]), and the last
/// line is `SC_TIMING`: setup WNS and TNS, hold WNS and TNS.
pub(crate) fn or_eval_io(files: &OrFiles, def: &Path, sdc: &Path, lat: &Path, io: bool) -> String {
    let mut t = or_read_io(files, def, sdc, io);
    t.push_str("set sta_recovery_removal_checks_enabled 0\n");
    if io {
        t.push_str("foreach nm [dict keys $sc_io] { set_propagated_clock [get_clocks $nm] }\n");
    } else {
        t.push_str("set_propagated_clock [all_clocks]\n");
    }
    t.push_str("estimate_parasitics -placement\n");
    if io {
        t.push_str(IO_LATENCY_TCL);
    }
    let _ = writeln!(t, "set f [open {} w]", lat.display());
    t.push_str(
        "foreach pin [all_registers -edge_triggered -clock_pins] {\n  \
         puts $f \"[get_full_name $pin] [get_property $pin arrival_max_rise] [get_property $pin arrival_max_fall] [get_property $pin slew_max_rise] [get_property $pin slew_max_fall]\"\n}\n\
         close $f\n\
         report_clock_skew -setup -digits 4\n\
         report_clock_skew -hold -digits 4\n\
         puts \"WNS setup [sta::time_sta_ui [sta::worst_slack_cmd max]] hold [sta::time_sta_ui [sta::worst_slack_cmd min]]\"\n\
         if {[catch {check_placement -verbose} msg]} { puts \"PLACEMENT illegal $msg\" } else { puts \"PLACEMENT legal\" }\n",
    );
    if io {
        t.push_str(TIMING_LINE);
    }
    t
}

/// The Tcl line that prints the setup and hold figures of the timer: `SC_TIMING` and the setup
/// WNS, the setup TNS, the hold WNS and the hold TNS, in the unit of the library.
pub(crate) const TIMING_LINE: &str = "puts \"SC_TIMING [sta::time_sta_ui [sta::worst_slack_cmd max]] [sta::time_sta_ui [sta::total_negative_slack_cmd max]] [sta::time_sta_ui [sta::worst_slack_cmd min]] [sta::time_sta_ui [sta::total_negative_slack_cmd min]]\"\n";

/// The reference tool's files.
pub(crate) struct OrFiles {
    pub(crate) lefs: Vec<PathBuf>,
    pub(crate) libertys: Vec<PathBuf>,
    pub(crate) set_rc: PathBuf,
    /// The time unit of the reports of the tool, in ns (the unit of the Liberty files).
    pub(crate) time_unit_ns: f64,
}

/// Runs a reference script under `measure`.
fn run_or(
    exe: &Path,
    bin: &Path,
    work: &Path,
    name: &str,
    script: &str,
    threads: u32,
    limits: (u64, u64),
) -> Result<(Measured, String)> {
    let tcl = work.join(format!("{name}.tcl"));
    std::fs::write(&tcl, script)?;
    let argv = [
        bin.display().to_string(),
        "-no_init".to_owned(),
        "-no_splash".to_owned(),
        "-threads".to_owned(),
        threads.to_string(),
        "-exit".to_owned(),
        tcl.display().to_string(),
    ];
    let (m, log) = crate::ref_pnr::measure(exe, work, work, name, limits.0, limits.1, &argv)?;
    let text = std::fs::read_to_string(&log).unwrap_or_default();
    if m.exit_code != Some(0) {
        bail!(
            "OpenROAD {name} failed ({m:?}); log {}:\n{}",
            log.display(),
            crate::ref_pnr::tail(&log, 40)
        );
    }
    Ok((m, text))
}

/// The arrival figures of a latency file (`pin rise fall slew_rise slew_fall` per line, ns):
/// count, smallest, largest and median rising arrival, the falling skew and the largest slew.
pub(crate) fn arrivals(text: &str) -> Result<(u64, f64, f64, f64, f64, f64)> {
    let mut rise = Vec::new();
    let mut fall = Vec::new();
    let mut slew: f64 = 0.0;
    for l in text.lines() {
        let w: Vec<&str> = l.split_whitespace().collect();
        let [_, r, f, sr, sf] = w.as_slice() else {
            bail!("bad latency line `{l}`");
        };
        for x in [sr, sf] {
            slew = slew.max(
                x.parse::<f64>()
                    .with_context(|| format!("bad slew in `{l}`"))?,
            );
        }
        rise.push(
            r.parse::<f64>()
                .with_context(|| format!("bad arrival in `{l}`"))?,
        );
        fall.push(
            f.parse::<f64>()
                .with_context(|| format!("bad arrival in `{l}`"))?,
        );
    }
    if rise.is_empty() {
        bail!("no register clock pin was timed");
    }
    rise.sort_by(f64::total_cmp);
    fall.sort_by(f64::total_cmp);
    let n = rise.len();
    Ok((
        n as u64,
        rise[0],
        rise[n - 1],
        rise[n / 2],
        fall[n - 1] - fall[0],
        slew,
    ))
}

/// The number after `key` on the line that starts with `start` in `text`.
fn after(text: &str, start: &str, key: &str) -> Option<f64> {
    text.lines()
        .find(|l| l.trim_start().starts_with(start))
        .and_then(|l| {
            let w: Vec<&str> = l.split_whitespace().collect();
            w.iter()
                .position(|x| *x == key)
                .and_then(|i| w.get(i + 1))
                .and_then(|v| v.parse().ok())
        })
}

/// The skew lines of `report_clock_skew` (`<value> setup skew`, `<value> hold skew`).
pub(crate) fn pair_skew(text: &str, kind: &str) -> Option<f64> {
    let tail = format!("{kind} skew");
    text.lines()
        .find(|l| l.trim_end().ends_with(&tail))
        .and_then(|l| l.split_whitespace().next())
        .and_then(|v| v.parse().ok())
}

/// The adoption figures of `cts.report` (its printed output).
pub(crate) fn adopted(text: &str) -> Result<(u64, f64, f64, bool)> {
    let v: serde_json::Value =
        serde_json::from_str(crate::pulp::timing::first_json(text).context("cts.report output")?)
            .context("cts.report output is not JSON")?;
    let mut reps = 0;
    let mut area = 0.0;
    let mut wire = 0.0;
    for t in v["trees"].as_array().context("cts.report has no trees")? {
        reps += t["buffers"].as_u64().unwrap_or(0) + t["inverters"].as_u64().unwrap_or(0);
        area += t["repeater_area_um2"].as_f64().unwrap_or(0.0);
        #[allow(clippy::cast_precision_loss, reason = "a wire length in DBU")]
        let w = t["steiner_wire_dbu"].as_i64().unwrap_or(0) as f64;
        wire += w;
    }
    let legal = !text.contains("PLC0107");
    Ok((reps, area, wire, legal))
}

/// Times and measures one tree DEF.
#[allow(clippy::too_many_arguments, reason = "the inputs of one evaluation")]
fn score(
    exe: &Path,
    sc: &Path,
    or: Option<(&Path, &OrFiles)>,
    work: &Path,
    tag: &str,
    def: &Path,
    sdc: &Path,
    knobs: &str,
    sclibs: &[PathBuf],
    threads: u32,
    limits: (u64, u64),
    dbu_per_um: f64,
) -> Result<TreeScore> {
    let mut s = TreeScore::default();
    if let Some((bin, files)) = or {
        let lat = work.join(format!("latency-{tag}.txt"));
        let (_, text) = run_or(
            exe,
            bin,
            work,
            &format!("or-eval-{tag}"),
            &or_eval(files, def, sdc, &lat),
            threads,
            limits,
        )?;
        let (n, lo, hi, med, fall, slew) =
            arrivals(&std::fs::read_to_string(&lat).with_context(|| lat.display().to_string())?)?;
        let u = files.time_unit_ns;
        s.sink_slew_max_ns = slew * u;
        s.sinks = n;
        s.latency_min_ns = lo * u;
        s.latency_max_ns = hi * u;
        s.latency_median_ns = med * u;
        s.skew_ns = (hi - lo) * u;
        s.skew_fall_ns = fall * u;
        s.pair_skew_setup_ns = pair_skew(&text, "setup").map(|x| x * u);
        s.pair_skew_hold_ns = pair_skew(&text, "hold").map(|x| x * u);
        s.wns_setup_ns = after(&text, "WNS", "setup").map(|x| x * u);
        s.wns_hold_ns = after(&text, "WNS", "hold").map(|x| x * u);
        s.legal_reference = text.contains("PLACEMENT legal");
    }
    let read = read_steps(sclibs, def, sdc)?;
    let (_, text) = run_sc(
        exe,
        sc,
        work,
        &format!("sc-adopt-{tag}"),
        &adopt_flow(knobs, &read)?,
        threads,
        limits,
        true,
    )?;
    let (reps, area, wire, legal) = adopted(&text)?;
    let (_, text) = run_sc(
        exe,
        sc,
        work,
        &format!("sc-time-{tag}"),
        &time_flow(knobs, &read)?,
        threads,
        limits,
        true,
    )?;
    let t = timer_figures(&text)?;
    s.timer_latency_min_ns = t.0;
    s.timer_latency_max_ns = t.1;
    s.timer_latency_median_ns = t.2;
    s.timer_skew_ns = t.3;
    s.timer_skew_fall_ns = t.4;
    s.timer_sink_slew_max_ns = t.5;
    s.repeaters = reps;
    s.repeater_area_um2 = area;
    s.clock_wire_um = wire / dbu_per_um;
    s.legal_ours = legal;
    Ok(s)
}

/// Runs the comparison and writes the result file; returns its path.
///
/// # Errors
/// A bad option, a missing tool or input, or a run that fails.
#[allow(
    clippy::too_many_lines,
    reason = "the steps of the comparison in order"
)]
pub fn run(root: &Path, o: &Options) -> Result<PathBuf> {
    let sdc = std::fs::canonicalize(&o.sdc).with_context(|| o.sdc.display().to_string())?;
    let mut list = Vec::new();
    for d in &o.defs {
        let (name, path) = match d.split_once('=') {
            Some((n, p)) => (n.to_owned(), PathBuf::from(p)),
            None => (
                Path::new(d)
                    .file_stem()
                    .map(|s| s.to_string_lossy().into_owned())
                    .context("a DEF without a file name")?,
                PathBuf::from(d),
            ),
        };
        let path = std::fs::canonicalize(&path).with_context(|| path.display().to_string())?;
        list.push((name, path));
    }
    let timeout_s = o.timeout_s.unwrap_or(1800);
    let mem_cap_gib = o.mem_cap_gib.unwrap_or(8);
    crate::ref_pnr::check_mem_cap(mem_cap_gib, crate::ref_pnr::mem_available_kib()?)?;
    let threads = o.threads.unwrap_or_else(crate::pulp::physical_cores);
    let limits = (timeout_s, mem_cap_gib);
    let config_text = std::fs::read_to_string(root.join(crate::ref_synth::CONFIG))
        .with_context(|| crate::ref_synth::CONFIG.to_owned())?;
    let kit_name = match o.kit {
        Kit::Sky130 => "sky130",
        Kit::Asap7 => "asap7",
    };
    let cts = crate::pulp::kit::cts_kit(&config_text, o.kit)?
        .with_context(|| format!("kit `{kit_name}` has no clock tree data (`cts_cells`)"))?;
    let sc = crate::ref_designs::sc_binary(root)?;
    let mut kit = crate::pulp::kit::prepare(root, o.kit, &sc)?;
    // The views of the macros join the kit: their libraries for `sc`, their LEF and Liberty
    // files for `OpenROAD`.
    let mut macro_lefs = Vec::new();
    if let Some(dir) = &o.macros {
        let dir = std::path::absolute(dir)
            .with_context(|| format!("cannot resolve {}", dir.display()))?;
        let (sclibs, lefs, libs) = crate::place_eval::macro_views(&dir)?;
        kit.sclibs.extend(sclibs);
        kit.libertys.extend(libs);
        macro_lefs = lefs;
    }
    let exe = std::env::current_exe().context("the xtask binary")?;
    let (or_bin, files, version) = if o.ours_only {
        (None, None, None)
    } else {
        let bin = crate::reference::binary("OpenROAD", "SC_OPENROAD", "bin/openroad")?;
        let orfs = std::env::var_os("SC_ORFS")
            .map(PathBuf::from)
            .context("SC_ORFS is not set (run inside `nix develop .#ref`)")?;
        let (platform, lefs) = crate::place_eval::platform_files(o.kit);
        let dir = orfs.join("flow/platforms").join(platform);
        let version = crate::ref_pnr::tool_version(&bin, "-version")?;
        (
            Some(bin),
            Some(OrFiles {
                lefs: lefs
                    .iter()
                    .map(|l| dir.join(l))
                    .chain(macro_lefs.iter().cloned())
                    .collect(),
                libertys: kit.libertys.clone(),
                set_rc: dir.join("setRC.tcl"),
                time_unit_ns: o.kit.time_unit_ns(),
            }),
            Some(version),
        )
    };
    let knobs = knobs_text(&cts, &o.set)?;
    let or_tree = match o.kit {
        Kit::Sky130 => OrTree::SameCells(&cts.cells),
        Kit::Asap7 => OrTree::Inferred {
            dont_use: &kit.dont_use,
        },
    };
    let stamp = crate::place_eval::now_stamp();
    let work_root = root.join("out/cts-compare").join(&stamp);
    let load_start = crate::pulp::load_average();
    println!(
        "inputs: sdc {}; threads {threads}; cells {}; slew limit {:?} ps; clock wire {} kOhm/um {} fF/um; knobs {:?}; refine {}; load average {load_start}",
        sdc.display(),
        cts.cells.join(" "),
        cts.max_slew_ps,
        cts.wire.clock.resistance_kohm_per_um,
        cts.wire.clock.capacitance_ff_per_um,
        o.set,
        o.refine,
    );
    let dbu_per_um = 1000.0;
    let mut rows = Vec::new();
    for (name, def) in &list {
        let work = work_root.join(name);
        std::fs::create_dir_all(&work)?;
        let read = read_steps(&kit.sclibs, def, &sdc)?;
        let (m_read, _) = run_sc(
            &exe,
            &sc,
            &work,
            "sc-read",
            &format!("{knobs}{read}"),
            threads,
            limits,
            false,
        )?;
        let ours_def = work.join("ours.def");
        let (m_cts, _) = run_sc(
            &exe,
            &sc,
            &work,
            "sc-cts",
            &build_flow(&knobs, &read, &ours_def, o.refine)?,
            threads,
            limits,
            false,
        )?;
        let or = or_bin.as_deref().zip(files.as_ref());
        let ours = score(
            &exe,
            &sc,
            or,
            &work,
            "ours",
            &ours_def,
            &sdc,
            &knobs,
            &kit.sclibs,
            threads,
            limits,
            dbu_per_um,
        )?;
        let (reference, reference_read, reference_cts) = if let Some((bin, f)) = or {
            let (r_read, _) = run_or(
                &exe,
                bin,
                &work,
                "or-read",
                &or_read(f, def, &sdc),
                threads,
                limits,
            )?;
            let or_def = work.join("reference.def");
            let (r_cts, _) = run_or(
                &exe,
                bin,
                &work,
                "or-cts",
                &or_cts(f, def, &sdc, &or_def, &or_tree),
                threads,
                limits,
            )?;
            let s = score(
                &exe,
                &sc,
                or,
                &work,
                "reference",
                &or_def,
                &sdc,
                &knobs,
                &kit.sclibs,
                threads,
                limits,
                dbu_per_um,
            )?;
            (Some(s), Some(Cost::of(&r_read)), Some(Cost::of(&r_cts)))
        } else {
            (None, None, None)
        };
        let row = Row {
            name: name.clone(),
            def: def.display().to_string(),
            ours: Some(ours),
            reference,
            ours_read: Cost::of(&m_read),
            ours_cts: Cost::of(&m_cts),
            reference_read,
            reference_cts,
        };
        print_row(&row);
        rows.push(row);
    }
    let file = ResultFile {
        schema_version: SCHEMA_VERSION,
        kit: kit_name.to_owned(),
        threads,
        cells: cts.cells.clone(),
        knobs: o.set.clone(),
        refine: o.refine,
        openroad_version: version,
        load_average_start: load_start,
        load_average_end: crate::pulp::load_average(),
        rows,
    };
    let out = o.out.clone().unwrap_or_else(|| {
        root.join("target/bench/cts-compare")
            .join(format!("{stamp}-cts-compare-{kit_name}.json"))
    });
    if let Some(p) = out.parent() {
        std::fs::create_dir_all(p)?;
    }
    std::fs::write(&out, serde_json::to_string_pretty(&file)? + "\n")?;
    println!("result: {}", out.display());
    Ok(out)
}

fn print_row(r: &Row) {
    let line = |who: &str, s: Option<&TreeScore>, read: Option<&Cost>, cts: Option<&Cost>| {
        let mut t = format!("{:<10} {who:<9}", r.name);
        if let Some(s) = s {
            let _ = write!(
                t,
                " latency {:.3}..{:.3} ns (median {:.3}), skew {:.3} ns (fall {:.3}), sink slew {:.3} ns, pair skew setup {:?} hold {:?}, repeaters {} ({:.1} um^2), clock wire {:.0} um, legal {}/{}, wns {:?}/{:?}; our timer latency {:.3}..{:.3} ns (median {:.3}), skew {:.3} ns (fall {:.3}), sink slew {:.3} ns",
                s.latency_min_ns,
                s.latency_max_ns,
                s.latency_median_ns,
                s.skew_ns,
                s.skew_fall_ns,
                s.sink_slew_max_ns,
                s.pair_skew_setup_ns,
                s.pair_skew_hold_ns,
                s.repeaters,
                s.repeater_area_um2,
                s.clock_wire_um,
                s.legal_ours,
                s.legal_reference,
                s.wns_setup_ns,
                s.wns_hold_ns,
                s.timer_latency_min_ns,
                s.timer_latency_max_ns,
                s.timer_latency_median_ns,
                s.timer_skew_ns,
                s.timer_skew_fall_ns,
                s.timer_sink_slew_max_ns,
            );
        }
        if let (Some(a), Some(b)) = (read, cts) {
            let _ = write!(
                t,
                "; tree {:.2} s wall {:.2} s CPU, peak {} MiB (read {} MiB)",
                b.wall_s - a.wall_s,
                b.cpu_s - a.cpu_s,
                b.peak_kib / 1024,
                a.peak_kib / 1024
            );
        }
        println!("{t}");
    };
    line(
        "ours",
        r.ours.as_ref(),
        Some(&r.ours_read),
        Some(&r.ours_cts),
    );
    line(
        "reference",
        r.reference.as_ref(),
        r.reference_read.as_ref(),
        r.reference_cts.as_ref(),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arrivals_give_latency_and_skew() {
        let (n, lo, hi, med, fall, slew) = arrivals(
            "a/CLK 1.5 501.4 0.05 0.06\nb/CLK 1.2 501.7 0.07 0.04\nc/CLK 1.3 501.5 0.01 0.02\n",
        )
        .unwrap();
        assert_eq!(n, 3);
        assert!((slew - 0.07).abs() < 1e-12);
        assert!((lo - 1.2).abs() < 1e-12 && (hi - 1.5).abs() < 1e-12);
        assert!((med - 1.3).abs() < 1e-12);
        assert!((fall - 0.3).abs() < 1e-9);
        assert!(arrivals("").is_err());
        assert!(arrivals("a 1\n").is_err());
        assert!(arrivals("a/CLK 1.5 501.4\n").is_err());
    }

    #[test]
    fn pair_skew_reads_the_report() {
        let t = "Clock clk\n 1.4105 source latency x ^\n--------------\n 1.1975 setup skew\n\n 0.2 hold skew\n";
        assert_eq!(pair_skew(t, "setup"), Some(1.1975));
        assert_eq!(pair_skew(t, "hold"), Some(0.2));
        assert_eq!(after("WNS setup 0.5 hold -0.1", "WNS", "hold"), Some(-0.1));
    }

    #[test]
    fn knobs_quote_text_and_keep_numbers() {
        let w = CtsKit {
            cells: vec!["buf".to_owned()],
            max_slew_ps: Some(400.0),
            wire: crate::place_eval::WireRc {
                signal: crate::pulp::kit::WireRcRow {
                    resistance_kohm_per_um: 1.0,
                    capacitance_ff_per_um: 2.0,
                },
                clock: crate::pulp::kit::WireRcRow {
                    resistance_kohm_per_um: 3.0,
                    capacitance_ff_per_um: 4.0,
                },
            },
        };
        let t = knobs_text(
            &w,
            &[
                "cts.builder=greedy_dme".to_owned(),
                "cts.max_detour_um=0".to_owned(),
            ],
        )
        .unwrap();
        assert!(t.contains("\"cts.builder\" = \"greedy_dme\"\n"), "{t}");
        assert!(t.contains("\"cts.max_detour_um\" = 0\n"), "{t}");
        assert!(t.contains("\"cts.max_slew_ps\" = 400.0\n"), "{t}");
        assert!(knobs_text(&w, &["nonsense".to_owned()]).is_err());
        // A swept slew limit replaces the limit of the kit: a second key is not TOML.
        let t = knobs_text(&w, &["cts.max_slew_ps=80".to_owned()]).unwrap();
        assert!(t.contains("\"cts.max_slew_ps\" = 80\n"), "{t}");
        assert!(!t.contains("400.0"), "{t}");
        t.parse::<toml::Table>().unwrap();
    }

    #[test]
    fn the_reference_tree_takes_the_cells_of_the_kit_or_infers_them() {
        let files = OrFiles {
            lefs: vec![],
            libertys: vec![],
            set_rc: PathBuf::from("rc.tcl"),
            time_unit_ns: 1.0,
        };
        let (d, s, o) = (Path::new("a.def"), Path::new("a.sdc"), Path::new("o.def"));
        let cells = ["b1".to_owned(), "b2".to_owned()];
        let t = or_cts(&files, d, s, o, &OrTree::SameCells(&cells));
        assert!(
            t.contains("-buf_list {b1 b2} -sink_clustering_enable"),
            "{t}"
        );
        assert!(!t.contains("set_dont_use"), "{t}");
        let no = ["*xp*".to_owned()];
        let t = or_cts(&files, d, s, o, &OrTree::Inferred { dont_use: &no });
        assert!(!t.contains("-buf_list"), "{t}");
        let (repair, dont_use, build) = (
            t.find("repair_clock_inverters").unwrap(),
            t.find("set_dont_use {*xp*}").unwrap(),
            t.find("clock_tree_synthesis -sink_clustering_enable -repair_clock_nets")
                .unwrap(),
        );
        assert!(repair < dont_use && dont_use < build, "{t}");
    }
}
