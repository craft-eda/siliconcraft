//! `cargo xtask bench place-eval`: one scorer for placed designs, ours and the reference flow's
//! alike, built on `sc` itself, with `OpenROAD` as an agreement check.
//!
//! For each placed DEF the release `sc` runs one flow under the hidden `bench corpus measure`
//! (wall time, CPU time and peak memory of the scoring): `io.read_def` builds the netlist, die,
//! rows, pins and placement from the file, `io.read_sdc` reads the constraints, `place.check`
//! measures the half-perimeter wirelength, `io.write_def` writes the design back (its
//! `COMPONENTS` give the cells, buffers and area), and `timing.report` and `timing.drc` time it
//! with ideal clocks and the placement wire estimate of the timer (`timing.wire = steiner`, the
//! unit RC of the kit, `timing.delay_calc = correlate`). These knobs are set in the knobs of
//! those two steps only, so the checkpoints of the other steps do not depend on them.
//!
//! `--check-openroad` makes `OpenROAD` (`SC_OPENROAD`) score the same DEF: the LEF and Liberty
//! files of the kit, the SDC, the `setRC.tcl` of the pinned ORFS platform (`SC_ORFS`) and
//! `estimate_parasitics -placement`, then the wirelength procedure of `bench ref-pnr`
//! ([`crate::ref_pnr::HPWL_PROC`]) and the same timing numbers. Every number of both sides is
//! compared with its tolerance ([`TOLERANCES`]); one beyond it fails the command after the
//! result file is written.
//!
//! The result file has one row per placement. Not part of CI.

use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};

use crate::pulp::kit::{Kit, WireRcRow};
use crate::ref_synth::{CONFIG, Config};
use crate::synth_area::{LibCells, liberty_files_cells};

/// The version of the result file.
const SCHEMA_VERSION: u32 = 1;

/// The wall time limit of each scoring run when `--timeout` is omitted, in seconds.
const DEFAULT_TIMEOUT_S: u64 = 1800;
/// The memory cap of each scoring run when `--mem-cap-gib` is omitted.
const DEFAULT_MEM_CAP_GIB: u64 = 8;

/// The folder of the timing report, in the working folder of a placement.
const REPORT_DIR: &str = "out/timing";
/// The DEF that `sc` writes back, in the working folder of a placement.
const SCORED_DEF: &str = "out/scored.def";
/// The run folder of `sc`, in the working folder of a placement.
const RUN_DIR: &str = "run";

/// The command line of `bench place-eval`.
pub(crate) struct Options {
    /// The placements: `NAME=FILE` or `FILE` (the name is then the file stem).
    pub defs: Vec<String>,
    pub sdc: PathBuf,
    pub kit: Kit,
    pub check_openroad: bool,
    /// The result file; `target/bench/place-eval/<UTC time>-place-eval-<kit>.json` when omitted.
    pub out: Option<PathBuf>,
    pub threads: Option<u32>,
    pub timeout_s: Option<u64>,
    pub mem_cap_gib: Option<u64>,
}

/// A placement to score.
#[derive(Debug, Clone, PartialEq)]
struct Placement {
    name: String,
    def: PathBuf,
}

/// `NAME=FILE` or `FILE`. A name is letters, digits, `.`, `_` and `-`.
fn placement(arg: &str) -> Result<Placement> {
    let (name, file) = match arg.split_once('=') {
        Some((n, f)) => (n.to_owned(), f),
        None => (
            Path::new(arg)
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default(),
            arg,
        ),
    };
    if name.is_empty()
        || !name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
    {
        bail!("--def {arg}: the name `{name}` is not letters, digits, `.`, `_` and `-`");
    }
    if file.is_empty() {
        bail!("--def {arg}: no file");
    }
    Ok(Placement {
        name,
        def: PathBuf::from(file),
    })
}

/// The placements of the command line; two with one name are refused.
fn placements(args: &[String]) -> Result<Vec<Placement>> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for a in args {
        let p = placement(a)?;
        if !seen.insert(p.name.clone()) {
            bail!(
                "two placements are named `{}`; name them with --def NAME=FILE",
                p.name
            );
        }
        out.push(p);
    }
    if out.is_empty() {
        bail!("`bench place-eval` needs at least one --def");
    }
    Ok(out)
}

/// The unit RC of the signal and the clock wires, in kOhm and fF per um.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub(crate) struct WireRc {
    pub signal: WireRcRow,
    pub clock: WireRcRow,
}

/// The wire estimate of the kit in `bench/reference/synth.toml` (`wire_signal`, `wire_clock`);
/// a kit without both is an error.
fn kit_wire(config_text: &str, kit: Kit) -> Result<WireRc> {
    let (signal, clock) = match kit {
        Kit::Sky130 => {
            let cfg: Config =
                toml::from_str(config_text).with_context(|| format!("bad {CONFIG}"))?;
            let lib = cfg
                .library
                .get("sky130_hd")
                .with_context(|| format!("{CONFIG}: no library `sky130_hd`"))?;
            (lib.wire_signal, lib.wire_clock)
        }
        Kit::Asap7 => {
            let e = crate::pulp::kit::entry(config_text, "asap7")?;
            (e.wire_signal, e.wire_clock)
        }
    };
    let name = match kit {
        Kit::Sky130 => "library `sky130_hd`",
        Kit::Asap7 => "kit `asap7`",
    };
    Ok(WireRc {
        signal: signal.with_context(|| format!("{CONFIG}: {name} has no `wire_signal`"))?,
        clock: clock.with_context(|| format!("{CONFIG}: {name} has no `wire_clock`"))?,
    })
}

/// The knobs of the timing steps: the placement wire estimate with the unit RC of the kit and
/// the delay calculation from the Liberty tables.
fn timer_knobs(w: &WireRc) -> serde_json::Value {
    serde_json::json!({
        "timing.delay_calc": "correlate",
        "timing.wire": "steiner",
        "wire.signal_r_kohm_per_um": w.signal.resistance_kohm_per_um,
        "wire.signal_c_ff_per_um": w.signal.capacitance_ff_per_um,
        "wire.clock_r_kohm_per_um": w.clock.resistance_kohm_per_um,
        "wire.clock_c_ff_per_um": w.clock.capacitance_ff_per_um,
    })
}

/// The scoring flow of one placement. `timing.drc` is the last step, so `--print-output`
/// prints its counts.
fn flow_text(sclibs: &[PathBuf], def: &Path, sdc: &Path, w: &WireRc) -> Result<String> {
    use crate::corpus::step_text;
    use serde_json::json;
    let knobs = format!(
        "knobs = {}\n",
        toml::Value::try_from(timer_knobs(w)).context("timing knobs")?
    );
    let report = json!({"out_dir": REPORT_DIR, "summary": true, "paths_txt": false,
        "paths_json": false, "points": false, "paths_per_endpoint": 1, "paths": 0,
        "digits": 4, "fanout": false, "cap": false, "nets": false,
        "endpoint_slacks": "none", "slack_bins": []});
    let steps = [
        (
            "load",
            "lib.load",
            json!({"corner": "tt", "sclib": sclibs.iter().map(|p| p.to_string_lossy()).collect::<Vec<_>>()}),
            false,
        ),
        (
            "def",
            "io.read_def",
            json!({"def": def.to_string_lossy()}),
            false,
        ),
        (
            "constraints",
            "io.read_sdc",
            json!({"files": [sdc.to_string_lossy()]}),
            false,
        ),
        ("hpwl", "place.check", json!({"require": "report"}), false),
        (
            "write",
            "io.write_def",
            json!({"out": SCORED_DEF, "def_version": "5.8"}),
            false,
        ),
        ("report", "timing.report", report, true),
        ("drc", "timing.drc", json!({"nets": "all"}), true),
    ];
    let mut t = String::new();
    for (path, command, params, timed) in steps {
        t += &step_text(path, command, &params)?;
        if timed {
            t += &knobs;
        }
        t.push('\n');
    }
    Ok(t)
}

/// The violation counts of the design rule check: pins above their transition limit, drivers
/// above their capacitance limit and above their fanout limit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Drc {
    pub transition: u64,
    pub capacitance: u64,
    pub fanout: u64,
}

/// The counts of the `--print-output` JSON of `timing.drc` in a step log.
fn parse_drc(log: &str) -> Result<Drc> {
    let v: serde_json::Value = serde_json::from_str(crate::pulp::timing::first_json(log)?)
        .context("the output of timing.drc is not JSON")?;
    let count = |class: &str| {
        v[class]["violations"]
            .as_u64()
            .with_context(|| format!("the output of timing.drc has no `{class}.violations`"))
    };
    Ok(Drc {
        transition: count("transition")?,
        capacitance: count("capacitance")?,
        fanout: count("fanout")?,
    })
}

/// Setup timing with ideal clocks: worst and total negative slack in ns, endpoints with a
/// negative slack, and timed endpoints.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub(crate) struct Setup {
    pub wns_ns: f64,
    pub tns_ns: f64,
    pub violating_endpoints: u64,
}

/// The setup `(total) all` row of `summary.txt` (ps in the file).
fn parse_report(summary: &str) -> Result<Setup> {
    let t = crate::ref_designs::parse_summary(summary)
        .context("summary.txt has no `(total) all` rows")?;
    Ok(Setup {
        wns_ns: t.setup_worst,
        tns_ns: t.setup_tns,
        violating_endpoints: t.setup_violators.context("summary.txt has no violators")?,
    })
}

/// Whether a Liberty cell is a buffer: no sequential group, no clock gate, one input pin and
/// one output pin whose `function` is that input.
fn is_buffer(c: &sc_io::liberty::Cell) -> bool {
    let dir = |d: &str| {
        c.pins
            .iter()
            .filter(|p| p.direction.as_deref() == Some(d))
            .collect::<Vec<_>>()
    };
    let (ins, outs) = (dir("input"), dir("output"));
    let ([a], [y]) = (ins.as_slice(), outs.as_slice()) else {
        return false;
    };
    let function = y.function.as_ref().map(|f| {
        f.value
            .chars()
            .filter(|ch| !matches!(ch, '"' | '(' | ')') && !ch.is_whitespace())
            .collect::<String>()
    });
    c.seq.is_none()
        && c.clock_gating_integrated_cell.is_none()
        && y.three_state.is_none()
        && function.as_deref() == Some(a.name.as_str())
}

/// The buffer cells of Liberty files.
fn buffer_cells(libertys: &[PathBuf]) -> Result<BTreeSet<String>> {
    let mut out = BTreeSet::new();
    for f in libertys {
        let bytes = std::fs::read(f).with_context(|| format!("cannot read {}", f.display()))?;
        let (lib, _) = sc_io::liberty::read(&bytes, &f.display().to_string())
            .map_err(|d| anyhow::anyhow!("{}: {d:?}", f.display()))?;
        out.extend(
            lib.cells
                .iter()
                .filter(|c| is_buffer(c))
                .map(|c| c.name.clone()),
        );
    }
    Ok(out)
}

/// Cells, buffers, the cells with no Liberty cell (physical only: well taps, end caps) and the
/// Liberty area of the others, in um^2.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub(crate) struct CellCounts {
    pub cells: u64,
    pub buffers: u64,
    pub physical_only: u64,
    pub area_um2: f64,
}

/// The cells of the `COMPONENTS` section of the DEF that `io.write_def` wrote: each statement
/// `- <name> <master> ... ;`. A master without a Liberty cell has no timing and no Liberty
/// area; it counts as a cell and as `physical_only`.
fn def_cells(def: &str, lib: &LibCells, buffers: &BTreeSet<String>) -> Result<CellCounts> {
    let start = def
        .lines()
        .position(|l| l.trim_start().starts_with("COMPONENTS "))
        .context("the written DEF has no COMPONENTS")?;
    let mut text = String::new();
    let mut ended = false;
    for l in def.lines().skip(start + 1) {
        if l.trim_start().starts_with("END COMPONENTS") {
            ended = true;
            break;
        }
        text += l;
        text.push('\n');
    }
    if !ended {
        bail!("the written DEF has no END COMPONENTS");
    }
    let mut out = CellCounts {
        cells: 0,
        buffers: 0,
        physical_only: 0,
        area_um2: 0.0,
    };
    for stmt in text.split(';') {
        let w: Vec<&str> = stmt.split_whitespace().collect();
        let ["-", _, master, ..] = w.as_slice() else {
            if w.is_empty() {
                continue;
            }
            bail!(
                "a COMPONENTS statement that is not `- name master`: {}",
                w.join(" ")
            );
        };
        out.cells += 1;
        match lib.get(*master) {
            Some(c) => out.area_um2 += c.area,
            None => out.physical_only += 1,
        }
        if buffers.contains(*master) {
            out.buffers += 1;
        }
    }
    Ok(out)
}

/// What `OpenROAD` measured on a placement.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub(crate) struct OpenroadScore {
    pub hpwl_dbu: f64,
    pub cells: u64,
    pub setup: Setup,
    pub drc: Drc,
    pub wall_s: f64,
    pub cpu_s: f64,
    pub max_rss_mib: u64,
}

/// The tag of the wirelength line of the `OpenROAD` script.
const OR_TAG: &str = "eval";

/// The `OpenROAD` script: the LEF and Liberty files, the DEF, the SDC, the platform `setRC.tcl`,
/// no recovery and removal checks (our timer has none), the placement estimate of the
/// parasitics, then the wirelength and the timing lines. `worst_slack_cmd`,
/// `total_negative_slack_cmd`, `endpoint_violation_count` and the three violation counts are
/// the ones the ORFS metrics report uses (`flow/scripts/report_metrics.tcl`); the times are in
/// the time unit of the Liberty files.
fn openroad_script(files: &OpenroadFiles, def: &Path, sdc: &Path) -> String {
    let mut t = String::new();
    for l in &files.lefs {
        let _ = writeln!(t, "read_lef {}", l.display());
    }
    for l in &files.libertys {
        let _ = writeln!(t, "read_liberty {}", l.display());
    }
    let _ = writeln!(t, "read_def {}", def.display());
    let _ = writeln!(t, "read_sdc {}", sdc.display());
    let _ = writeln!(t, "source {}", files.set_rc.display());
    t.push_str("set sta_recovery_removal_checks_enabled 0\n");
    t.push_str("estimate_parasitics -placement\n");
    t.push_str(crate::ref_pnr::HPWL_PROC);
    let _ = writeln!(t, "sc_report {OR_TAG}");
    t.push_str(
        "puts \"SETUP wns [sta::time_sta_ui [sta::worst_slack_cmd max]] \
         tns [sta::time_sta_ui [sta::total_negative_slack_cmd max]] \
         violators [sta::endpoint_violation_count max]\"\n\
         puts \"DRC transition [sta::max_slew_violation_count] \
         capacitance [sta::max_capacitance_violation_count] \
         fanout [sta::max_fanout_violation_count]\"\n",
    );
    t
}

/// The wirelength, cell count and timing lines of the `OpenROAD` log; times are scaled by
/// `time_unit_ns`. The measurement fields are left 0 for the caller.
fn parse_openroad(log: &str, time_unit_ns: f64) -> Result<OpenroadScore> {
    let (cells, hpwl_dbu) = crate::ref_pnr::parse_metric(log, OR_TAG)
        .context("the OpenROAD log has no wirelength line")?;
    let words = |tag: &str| -> Option<Vec<&str>> {
        log.lines()
            .find(|l| l.starts_with(&format!("{tag} ")))
            .map(|l| l.split_whitespace().collect())
    };
    let setup = match words("SETUP").as_deref() {
        Some(["SETUP", "wns", w, "tns", t, "violators", v]) => Setup {
            wns_ns: w.parse::<f64>().context("WNS")? * time_unit_ns,
            tns_ns: t.parse::<f64>().context("TNS")? * time_unit_ns,
            violating_endpoints: v.parse().context("violators")?,
        },
        _ => bail!("the OpenROAD log has no SETUP line"),
    };
    let drc = match words("DRC").as_deref() {
        Some(["DRC", "transition", s, "capacitance", c, "fanout", f]) => Drc {
            transition: s.parse().context("transition")?,
            capacitance: c.parse().context("capacitance")?,
            fanout: f.parse().context("fanout")?,
        },
        _ => bail!("the OpenROAD log has no DRC line"),
    };
    Ok(OpenroadScore {
        hpwl_dbu,
        cells,
        setup,
        drc,
        wall_s: 0.0,
        cpu_s: 0.0,
        max_rss_mib: 0,
    })
}

/// The signal and clock RC that a platform `setRC.tcl` gives `estimate_parasitics`, in kOhm
/// and fF per um: `set_wire_rc -signal|-clock` with `-resistance` and `-capacitance`, or with
/// `-layer L` and the values of `set_layer_rc -layer L`. The file is in the Liberty units
/// (kOhm and `cap_unit_pf` pF).
fn platform_wire_rc(set_rc: &str, cap_unit_pf: f64) -> Result<WireRc> {
    let value = |w: &[&str], key: &str| -> Option<f64> {
        w.iter()
            .position(|x| *x == key)
            .and_then(|i| w.get(i + 1)?.parse().ok())
    };
    let mut layers: Vec<(String, f64, f64)> = Vec::new();
    let (mut signal, mut clock) = (None, None);
    for l in set_rc.lines() {
        let w: Vec<&str> = l.split_whitespace().collect();
        match w.first() {
            Some(&"set_layer_rc") => {
                if let Some(i) = w.iter().position(|x| *x == "-layer") {
                    let name =
                        (*w.get(i + 1).context("set_layer_rc -layer without a name")?).to_owned();
                    let r = value(&w, "-resistance").context("set_layer_rc without -resistance")?;
                    let c =
                        value(&w, "-capacitance").context("set_layer_rc without -capacitance")?;
                    layers.push((name, r, c));
                }
            }
            Some(&"set_wire_rc") => {
                let rc = if let Some(i) = w.iter().position(|x| *x == "-layer") {
                    let name = *w.get(i + 1).context("set_wire_rc -layer without a name")?;
                    let (_, r, c) = layers.iter().find(|(n, ..)| n == name).with_context(|| {
                        format!(
                            "set_wire_rc names layer `{name}`, which has no set_layer_rc before it"
                        )
                    })?;
                    (*r, *c)
                } else {
                    (
                        value(&w, "-resistance").context("set_wire_rc without -resistance")?,
                        value(&w, "-capacitance").context("set_wire_rc without -capacitance")?,
                    )
                };
                let row = WireRcRow {
                    resistance_kohm_per_um: rc.0,
                    capacitance_ff_per_um: rc.1 * cap_unit_pf * 1000.0,
                };
                if w.contains(&"-signal") {
                    signal = Some(row);
                }
                if w.contains(&"-clock") {
                    clock = Some(row);
                }
            }
            _ => {}
        }
    }
    Ok(WireRc {
        signal: signal.context("setRC.tcl has no set_wire_rc -signal")?,
        clock: clock.context("setRC.tcl has no set_wire_rc -clock")?,
    })
}

/// Refuses kit data that is not the RC of the platform file, so both timers see one wire.
fn check_wire(kit: &WireRc, platform: &WireRc) -> Result<()> {
    let same = |a: f64, b: f64| (a - b).abs() <= 1e-9 * a.abs().max(b.abs());
    for (what, k, p) in [
        ("signal", kit.signal, platform.signal),
        ("clock", kit.clock, platform.clock),
    ] {
        if !same(k.resistance_kohm_per_um, p.resistance_kohm_per_um)
            || !same(k.capacitance_ff_per_um, p.capacitance_ff_per_um)
        {
            bail!(
                "the {what} wire RC of {CONFIG} ({} kOhm/um, {} fF/um) is not the one of the \
                 platform setRC.tcl ({} kOhm/um, {} fF/um)",
                k.resistance_kohm_per_um,
                k.capacitance_ff_per_um,
                p.resistance_kohm_per_um,
                p.capacitance_ff_per_um
            );
        }
    }
    Ok(())
}

/// The largest difference of two numbers that still agree: `abs`, or `rel` times the
/// magnitude of the `OpenROAD` value, whichever is larger. A number that is not `gated` is
/// compared and printed but does not fail the command.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub(crate) struct Tolerance {
    pub abs: f64,
    pub rel: f64,
    pub gated: bool,
}

impl Tolerance {
    fn agrees(self, sc: f64, openroad: f64) -> bool {
        (sc - openroad).abs() <= self.abs.max(self.rel * openroad.abs())
    }
}

/// The tolerance of every compared number. The wirelength is the same sum of exact half units
/// on both sides and must be equal; the cell count must be equal. The setup numbers come from
/// two delay calculators and two Steiner tree builders on the same unit RC; their tolerances
/// hold the largest difference measured on the four `serial_link` sky130 placements (WNS 2.2 %,
/// TNS 0.7 %, violating endpoints equal) with a margin. The design rule counts are not gated:
/// the two timers check different pins (our timer does not check the slew of a pin that no
/// launch reaches, nor the load of an input port against its driving cell), see the method
/// page.
pub(crate) const TOLERANCES: [(&str, Tolerance); 8] = [
    (
        "hpwl_dbu",
        Tolerance {
            abs: 0.5,
            rel: 0.0,
            gated: true,
        },
    ),
    (
        "cells",
        Tolerance {
            abs: 0.0,
            rel: 0.0,
            gated: true,
        },
    ),
    (
        "wns_ns",
        Tolerance {
            abs: 0.01,
            rel: 0.03,
            gated: true,
        },
    ),
    (
        "tns_ns",
        Tolerance {
            abs: 0.1,
            rel: 0.02,
            gated: true,
        },
    ),
    (
        "violating_endpoints",
        Tolerance {
            abs: 2.0,
            rel: 0.01,
            gated: true,
        },
    ),
    (
        "transition_violations",
        Tolerance {
            abs: 2.0,
            rel: 0.1,
            gated: false,
        },
    ),
    (
        "capacitance_violations",
        Tolerance {
            abs: 2.0,
            rel: 0.1,
            gated: false,
        },
    ),
    (
        "fanout_violations",
        Tolerance {
            abs: 2.0,
            rel: 0.1,
            gated: false,
        },
    ),
];

/// One compared number.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct Agreement {
    pub metric: String,
    pub sc: f64,
    pub openroad: f64,
    pub delta: f64,
    pub tolerance: Tolerance,
    pub agrees: bool,
}

#[allow(clippy::cast_precision_loss, reason = "a count far below 2^53")]
fn count(n: u64) -> f64 {
    n as f64
}

/// Every number of `TOLERANCES`, ours against `OpenROAD`'s.
fn compare(sc: &Score, or: &OpenroadScore) -> Vec<Agreement> {
    let pairs = [
        (sc.hpwl_dbu, or.hpwl_dbu),
        (count(sc.cells.cells), count(or.cells)),
        (sc.setup.wns_ns, or.setup.wns_ns),
        (sc.setup.tns_ns, or.setup.tns_ns),
        (
            count(sc.setup.violating_endpoints),
            count(or.setup.violating_endpoints),
        ),
        (count(sc.drc.transition), count(or.drc.transition)),
        (count(sc.drc.capacitance), count(or.drc.capacitance)),
        (count(sc.drc.fanout), count(or.drc.fanout)),
    ];
    TOLERANCES
        .iter()
        .zip(pairs)
        .map(|((metric, tol), (a, b))| Agreement {
            metric: (*metric).to_owned(),
            sc: a,
            openroad: b,
            delta: a - b,
            tolerance: *tol,
            agrees: tol.agrees(a, b),
        })
        .collect()
}

/// What `sc` measured on a placement.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub(crate) struct Score {
    pub hpwl_dbu: f64,
    pub cells: CellCounts,
    pub setup: Setup,
    pub drc: Drc,
}

/// One row of the result file: a placement.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct Row {
    pub name: String,
    pub def: String,
    pub def_sha256: String,
    #[serde(flatten)]
    pub score: Score,
    pub wall_s: f64,
    pub cpu_s: f64,
    pub max_rss_mib: u64,
    pub sampled_peak_mib: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub openroad: Option<OpenroadScore>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub agreement: Vec<Agreement>,
}

/// The result file.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct Results {
    pub schema_version: u32,
    pub kit: String,
    pub sdc: String,
    pub sdc_sha256: String,
    pub siliconcraft_commit: String,
    pub threads: u32,
    pub wire: WireRc,
    pub load_average_start: String,
    pub load_average_end: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub openroad: Option<String>,
    pub tolerances: Vec<(String, Tolerance)>,
    pub rows: Vec<Row>,
}

fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .fold(String::new(), |mut s, b| {
            let _ = write!(s, "{b:02x}");
            s
        })
}

/// The table that the command prints.
fn table(r: &Results) -> String {
    let mut t = format!(
        "{:<20} {:>14} {:>7} {:>7} {:>11} {:>9} {:>11} {:>6} {:>6} {:>5} {:>5} {:>7} {:>6}\n",
        "placement",
        "hpwl_dbu",
        "cells",
        "bufs",
        "area_um2",
        "wns_ns",
        "tns_ns",
        "viol",
        "slew",
        "cap",
        "fan",
        "wall_s",
        "mib"
    );
    for row in &r.rows {
        let s = &row.score;
        let _ = writeln!(
            t,
            "{:<20} {:>14.1} {:>7} {:>7} {:>11.1} {:>9.4} {:>11.4} {:>6} {:>6} {:>5} {:>5} {:>7.1} {:>6}",
            row.name,
            s.hpwl_dbu,
            s.cells.cells,
            s.cells.buffers,
            s.cells.area_um2,
            s.setup.wns_ns,
            s.setup.tns_ns,
            s.setup.violating_endpoints,
            s.drc.transition,
            s.drc.capacitance,
            s.drc.fanout,
            row.wall_s,
            row.max_rss_mib
        );
        if let Some(o) = &row.openroad {
            let _ = writeln!(
                t,
                "{:<20} {:>14.1} {:>7} {:>7} {:>11} {:>9.4} {:>11.4} {:>6} {:>6} {:>5} {:>5} {:>7.1} {:>6}",
                "  OpenROAD",
                o.hpwl_dbu,
                o.cells,
                "",
                "",
                o.setup.wns_ns,
                o.setup.tns_ns,
                o.setup.violating_endpoints,
                o.drc.transition,
                o.drc.capacitance,
                o.drc.fanout,
                o.wall_s,
                o.max_rss_mib
            );
        }
        for a in row.agreement.iter().filter(|a| !a.agrees) {
            let _ = writeln!(
                t,
                "  differs{}: {} sc {} OpenROAD {} (delta {}, tolerance {} or {} of OpenROAD)",
                if a.tolerance.gated {
                    ""
                } else {
                    " (not gated)"
                },
                a.metric,
                a.sc,
                a.openroad,
                a.delta,
                a.tolerance.abs,
                a.tolerance.rel
            );
        }
    }
    t
}

/// The differing gated numbers of every row, one line each; empty when they all agree.
fn disagreements(r: &Results) -> Vec<String> {
    r.rows
        .iter()
        .flat_map(|row| {
            row.agreement
                .iter()
                .filter(|a| !a.agrees && a.tolerance.gated)
                .map(move |a| format!("{}: {}", row.name, a.metric))
        })
        .collect()
}

/// The files `OpenROAD` reads besides the DEF and the SDC: the `TECH_LEF` and `SC_LEF` of the
/// platform `config.mk` (the RVT cells on `asap7`, the threshold of the kit), the Liberty files
/// of the kit and the platform `setRC.tcl`.
struct OpenroadFiles {
    lefs: Vec<PathBuf>,
    libertys: Vec<PathBuf>,
    set_rc: PathBuf,
}

/// The platform folder and its `TECH_LEF` and `SC_LEF`, relative to it.
fn platform_files(kit: Kit) -> (&'static str, [&'static str; 2]) {
    match kit {
        Kit::Sky130 => (
            "sky130hd",
            ["lef/sky130_fd_sc_hd.tlef", "lef/sky130_fd_sc_hd_merged.lef"],
        ),
        Kit::Asap7 => (
            "asap7",
            [
                "lef/asap7_tech_1x_201209.lef",
                "lef/asap7sc7p5t_28_R_1x_220121a.lef",
            ],
        ),
    }
}

/// What the `OpenROAD` check needs.
struct OpenroadEnv {
    bin: PathBuf,
    files: OpenroadFiles,
    version: String,
}

/// Scores one placement with `sc`, in `work`.
#[allow(
    clippy::too_many_arguments,
    reason = "the inputs of one scoring run, passed down from `run`"
)]
fn score_sc(
    exe: &Path,
    sc: &Path,
    work: &Path,
    flow: &str,
    threads: u32,
    limits: (u64, u64),
    lib: &LibCells,
    buffers: &BTreeSet<String>,
) -> Result<(Score, crate::pulp::proctree::Measured)> {
    std::fs::create_dir_all(work.join("out"))?;
    let flow_file = work.join("flow.toml");
    std::fs::write(&flow_file, flow)?;
    let argv = [
        sc.display().to_string(),
        "run".to_owned(),
        flow_file.display().to_string(),
        "--color".to_owned(),
        "never".to_owned(),
        "--run-dir".to_owned(),
        RUN_DIR.to_owned(),
        "--set".to_owned(),
        format!("run.threads={threads}"),
        "--print-output".to_owned(),
    ];
    let (m, log) = crate::ref_pnr::measure(exe, work, work, "sc", limits.0, limits.1, &argv)?;
    let text = std::fs::read_to_string(&log).unwrap_or_default();
    if m.exit_code != Some(0) {
        bail!(
            "sc did not score the placement ({m:?}); log {}:\n{}",
            log.display(),
            crate::ref_pnr::tail(&log, 40)
        );
    }
    let metrics = crate::place::ispd::metrics(&work.join(RUN_DIR))?;
    let hpwl_dbu = metrics
        .iter()
        .rev()
        .find(|r| r.0 == "place.hpwl.dbu")
        .map(|r| r.2)
        .context("the run wrote no metric `place.hpwl.dbu`")?;
    let summary = std::fs::read_to_string(work.join(REPORT_DIR).join("summary.txt"))
        .context("timing.report wrote no summary.txt")?;
    let written = std::fs::read_to_string(work.join(SCORED_DEF))
        .with_context(|| format!("io.write_def wrote no {SCORED_DEF}"))?;
    let score = Score {
        hpwl_dbu,
        cells: def_cells(&written, lib, buffers)?,
        setup: parse_report(&summary)?,
        drc: parse_drc(&text)?,
    };
    // The checkpoints and the written DEF are as large as the design; the logs stay.
    std::fs::remove_dir_all(work.join(RUN_DIR)).ok();
    std::fs::remove_file(work.join(SCORED_DEF)).ok();
    Ok((score, m))
}

/// Scores one placement with `OpenROAD`, in `work`.
fn score_openroad(
    exe: &Path,
    env: &OpenroadEnv,
    work: &Path,
    def: &Path,
    sdc: &Path,
    kit: Kit,
    limits: (u64, u64),
) -> Result<OpenroadScore> {
    let tcl = work.join("openroad.tcl");
    std::fs::write(&tcl, openroad_script(&env.files, def, sdc))?;
    let argv = [
        env.bin.display().to_string(),
        "-no_init".to_owned(),
        "-no_splash".to_owned(),
        "-exit".to_owned(),
        tcl.display().to_string(),
    ];
    let (m, log) = crate::ref_pnr::measure(exe, work, work, "openroad", limits.0, limits.1, &argv)?;
    let text = std::fs::read_to_string(&log).unwrap_or_default();
    if m.exit_code != Some(0) {
        bail!(
            "OpenROAD did not score {} ({m:?}); log {}:\n{}",
            def.display(),
            log.display(),
            crate::ref_pnr::tail(&log, 40)
        );
    }
    let mut s = parse_openroad(&text, kit.time_unit_ns())?;
    s.wall_s = m.wall_s;
    s.cpu_s = m.cpu_s;
    s.max_rss_mib = m.max_rss_kib / 1024;
    Ok(s)
}

/// The UTC time of now, as the result files name it.
#[allow(
    clippy::disallowed_methods,
    reason = "the time stamp of the result file name, not a result"
)]
fn now_stamp() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    crate::pulp::results::utc_stamp(secs)
}

/// Scores every placement and writes the result file; returns its path.
///
/// # Errors
/// A bad option, a missing tool or input, a scoring run that fails, or, with
/// `--check-openroad`, a number beyond its tolerance (after the file is written).
#[allow(
    clippy::too_many_lines,
    reason = "the inputs, the scoring of each placement and the result file in one place"
)]
pub(crate) fn run(root: &Path, o: &Options) -> Result<PathBuf> {
    let list = placements(&o.defs)?;
    let defs: Vec<PathBuf> = list
        .iter()
        .map(|p| std::path::absolute(&p.def).with_context(|| p.def.display().to_string()))
        .collect::<Result<_>>()?;
    for d in &defs {
        if !d.is_file() {
            bail!("{} does not exist", d.display());
        }
    }
    let sdc = std::path::absolute(&o.sdc)?;
    let sdc_bytes =
        std::fs::read(&sdc).with_context(|| format!("cannot read {}", sdc.display()))?;
    let timeout_s = o.timeout_s.unwrap_or(DEFAULT_TIMEOUT_S);
    let mem_cap_gib = o.mem_cap_gib.unwrap_or(DEFAULT_MEM_CAP_GIB);
    crate::ref_pnr::check_mem_cap(mem_cap_gib, crate::ref_pnr::mem_available_kib()?)?;
    let threads = o.threads.unwrap_or_else(crate::pulp::physical_cores);
    let config_text =
        std::fs::read_to_string(root.join(CONFIG)).with_context(|| CONFIG.to_owned())?;
    let wire = kit_wire(&config_text, o.kit)?;

    let openroad = if o.check_openroad {
        let bin = crate::reference::binary("OpenROAD", "SC_OPENROAD", "bin/openroad")?;
        let orfs = std::env::var_os("SC_ORFS")
            .map(PathBuf::from)
            .context("SC_ORFS is not set (run inside `nix develop .#ref`)")?;
        let (platform, lefs) = platform_files(o.kit);
        let dir = orfs.join("flow/platforms").join(platform);
        let set_rc = dir.join("setRC.tcl");
        let text = std::fs::read_to_string(&set_rc)
            .with_context(|| format!("cannot read {}", set_rc.display()))?;
        check_wire(&wire, &platform_wire_rc(&text, o.kit.cap_unit_pf())?)
            .with_context(|| set_rc.display().to_string())?;
        let version = crate::ref_pnr::tool_version(&bin, "-version")?;
        Some(OpenroadEnv {
            bin,
            files: OpenroadFiles {
                lefs: lefs.iter().map(|l| dir.join(l)).collect(),
                libertys: Vec::new(),
                set_rc,
            },
            version,
        })
    } else {
        None
    };

    let sc = crate::ref_designs::sc_binary(root)?;
    let kit = crate::pulp::kit::prepare(root, o.kit, &sc)?;
    let mut openroad = openroad;
    if let Some(env) = &mut openroad {
        env.files.libertys.clone_from(&kit.libertys);
    }
    let lib = liberty_files_cells(&kit.libertys)?;
    let buffers = buffer_cells(&kit.libertys)?;
    let exe = std::env::current_exe().context("the xtask binary")?;
    let stamp = now_stamp();
    let kit_name = match o.kit {
        Kit::Sky130 => "sky130",
        Kit::Asap7 => "asap7",
    };
    let work_root = root.join("out/place-eval").join(&stamp);
    let load_start = crate::pulp::load_average();
    println!(
        "inputs: sdc {}; kit {kit_name}; threads {threads}; timeout {timeout_s} s and memory cap \
         {mem_cap_gib} GiB per run; signal wire {} kOhm/um {} fF/um, clock wire {} kOhm/um {} \
         fF/um; load average {load_start}",
        sdc.display(),
        wire.signal.resistance_kohm_per_um,
        wire.signal.capacitance_ff_per_um,
        wire.clock.resistance_kohm_per_um,
        wire.clock.capacitance_ff_per_um,
    );
    let limits = (timeout_s, mem_cap_gib);
    let mut rows = Vec::new();
    for (p, def) in list.iter().zip(&defs) {
        let work = work_root.join(&p.name);
        std::fs::create_dir_all(&work)?;
        let def_bytes =
            std::fs::read(def).with_context(|| format!("cannot read {}", def.display()))?;
        let flow = flow_text(&kit.sclibs, def, &sdc, &wire)?;
        let (score, m) = score_sc(&exe, &sc, &work, &flow, threads, limits, &lib, &buffers)
            .with_context(|| p.name.clone())?;
        let or = match &openroad {
            Some(env) => Some(
                score_openroad(&exe, env, &work, def, &sdc, o.kit, limits)
                    .with_context(|| p.name.clone())?,
            ),
            None => None,
        };
        let agreement = or.as_ref().map(|x| compare(&score, x)).unwrap_or_default();
        rows.push(Row {
            name: p.name.clone(),
            def: def.display().to_string(),
            def_sha256: sha256_hex(&def_bytes),
            score,
            wall_s: (m.wall_s * 10.0).round() / 10.0,
            cpu_s: (m.cpu_s * 10.0).round() / 10.0,
            max_rss_mib: m.max_rss_kib / 1024,
            sampled_peak_mib: m.sampled_peak_kib / 1024,
            openroad: or,
            agreement,
        });
    }
    let results = Results {
        schema_version: SCHEMA_VERSION,
        kit: kit_name.to_owned(),
        sdc: sdc.display().to_string(),
        sdc_sha256: sha256_hex(&sdc_bytes),
        siliconcraft_commit: crate::ref_designs::repo_commit(root),
        threads,
        wire,
        load_average_start: load_start,
        load_average_end: crate::pulp::load_average(),
        openroad: openroad.as_ref().map(|e| e.version.clone()),
        tolerances: TOLERANCES
            .iter()
            .map(|(m, t)| ((*m).to_owned(), *t))
            .collect(),
        rows,
    };
    print!("{}", table(&results));
    let out = match &o.out {
        Some(p) => p.clone(),
        None => root
            .join("target/bench/place-eval")
            .join(format!("{stamp}-place-eval-{kit_name}.json")),
    };
    if let Some(dir) = out.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(&out, serde_json::to_string_pretty(&results)? + "\n")?;
    println!(
        "wrote {}; load average {}",
        out.display(),
        results.load_average_end
    );
    let differ = disagreements(&results);
    if !differ.is_empty() {
        bail!(
            "sc and OpenROAD differ beyond the tolerance: {}",
            differ.join(", ")
        );
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_placement_is_named_by_its_option_or_its_file() {
        assert_eq!(
            placement("ours=/x/placed.def").unwrap(),
            Placement {
                name: "ours".into(),
                def: "/x/placed.def".into()
            }
        );
        assert_eq!(placement("/x/orfs-repair.def").unwrap().name, "orfs-repair");
        let e = placement("a b=/x.def").unwrap_err().to_string();
        assert!(e.contains("the name `a b` is not letters"), "{e}");
        let e = placement("x=").unwrap_err().to_string();
        assert!(e.contains("no file"), "{e}");
        let e = placements(&["/a/placed.def".into(), "/b/placed.def".into()])
            .unwrap_err()
            .to_string();
        assert!(e.contains("two placements are named `placed`"), "{e}");
        assert!(placements(&[]).is_err());
    }

    const CONFIG_TEXT: &str = r#"
[design]

[library.sky130_hd]
liberty = "hd.lib"
dont_use = []
tiehi = { cell = "conb", pin = "HI" }
tielo = { cell = "conb", pin = "LO" }
driving_cell = "buf"
load_ff = 1.0
wire_signal = { resistance_kohm_per_um = 1.0e-3, capacitance_ff_per_um = 0.17 }
wire_clock = { resistance_kohm_per_um = 2.0e-4, capacitance_ff_per_um = 0.21 }

[kit.asap7]
liberty = ["a.lib"]
tech_lef = "t.lef"
cell_lefs = []
dont_use = []
"#;

    /// The RC comes from the kit entry; a kit without it is an error, never a default.
    #[test]
    fn the_wire_rc_is_the_kit_data() {
        let w = kit_wire(CONFIG_TEXT, Kit::Sky130).unwrap();
        assert_eq!(w.signal.resistance_kohm_per_um, 1.0e-3);
        assert_eq!(w.signal.capacitance_ff_per_um, 0.17);
        assert_eq!(w.clock.resistance_kohm_per_um, 2.0e-4);
        assert_eq!(w.clock.capacitance_ff_per_um, 0.21);
        let e = kit_wire(CONFIG_TEXT, Kit::Asap7).unwrap_err().to_string();
        assert!(e.contains("kit `asap7` has no `wire_signal`"), "{e}");
    }

    /// The repository data is the RC of the pinned platform files: each row is checked against
    /// the setRC.tcl lines it copies (a mutation of a digit in `synth.toml` fails).
    #[test]
    fn the_repository_wire_rc_is_the_platform_rc() {
        let text = std::fs::read_to_string(crate::workspace_root().join(CONFIG)).unwrap();
        let sky = kit_wire(&text, Kit::Sky130).unwrap();
        let sky130_set_rc = "set_layer_rc -layer li1 -capacitance 1.499e-04 -resistance 7.176e-02\n\
            set_layer_rc -layer met1 -capacitance 1.72375E-04 -resistance 1.20565E-03\n\
            set_layer_rc -layer met2 -capacitance 1.36233E-04 -resistance 1.22132E-03\n\
            set_layer_rc -layer met3 -capacitance 2.14962E-04 -resistance 1.66281E-04\n\
            set_wire_rc -signal -layer met1\n\
            set_wire_rc -clock -layer met3\n";
        check_wire(&sky, &platform_wire_rc(sky130_set_rc, 1.0).unwrap()).unwrap();
        let asap7 = kit_wire(&text, Kit::Asap7).unwrap();
        let asap7_set_rc = "set_wire_rc -signal -resistance 2.65684E-02 -capacitance 1.65790E-01\n\
            set_wire_rc -clock -resistance 2.14161E-02 -capacitance 1.45426E-01\n";
        check_wire(&asap7, &platform_wire_rc(asap7_set_rc, 0.001).unwrap()).unwrap();
    }

    /// Both forms of `set_wire_rc`, the layer form through `set_layer_rc`, and the capacitance
    /// unit; a layer named before its RC, a missing clock line and a different value are
    /// refused.
    #[test]
    fn the_platform_rc_is_read_from_both_forms() {
        let w = platform_wire_rc(
            "set_layer_rc -layer met1 -capacitance 1.5E-04 -resistance 1.25E-03\n\
             set_layer_rc -via mcon -resistance 9.2E-3\n\
             set_wire_rc -signal -layer met1\n\
             set_wire_rc -clock -resistance 2.0e-4 -capacitance 2.5e-4\n",
            1.0,
        )
        .unwrap();
        assert_eq!(w.signal.resistance_kohm_per_um, 1.25e-3);
        assert!((w.signal.capacitance_ff_per_um - 0.15).abs() < 1e-15);
        assert_eq!(w.clock.resistance_kohm_per_um, 2.0e-4);
        assert!((w.clock.capacitance_ff_per_um - 0.25).abs() < 1e-15);
        // ASAP7: the file is in fF.
        let a = platform_wire_rc(
            "set_wire_rc -signal -resistance 1 -capacitance 0.2\nset_wire_rc -clock -resistance 1 -capacitance 0.3\n",
            0.001,
        )
        .unwrap();
        assert!((a.signal.capacitance_ff_per_um - 0.2).abs() < 1e-15);
        let e = platform_wire_rc("set_wire_rc -signal -layer m1\n", 1.0)
            .unwrap_err()
            .to_string();
        assert!(
            e.contains("names layer `m1`, which has no set_layer_rc"),
            "{e}"
        );
        let e = platform_wire_rc("set_wire_rc -signal -resistance 1 -capacitance 1\n", 1.0)
            .unwrap_err()
            .to_string();
        assert!(e.contains("no set_wire_rc -clock"), "{e}");
        let mut other = w;
        other.clock.capacitance_ff_per_um *= 1.001;
        let e = check_wire(&w, &other).unwrap_err().to_string();
        assert!(e.contains("the clock wire RC"), "{e}");
        check_wire(&w, &w).unwrap();
    }

    fn wire() -> WireRc {
        WireRc {
            signal: WireRcRow {
                resistance_kohm_per_um: 1.0e-3,
                capacitance_ff_per_um: 0.17,
            },
            clock: WireRcRow {
                resistance_kohm_per_um: 2.0e-4,
                capacitance_ff_per_um: 0.21,
            },
        }
    }

    /// The flow reads the DEF and the SDC, measures, writes, then times; the timer knobs are on
    /// the two timing steps only (a mutation that puts them on every step or drops one knob
    /// fails), and the design rule check is last so its output is printed.
    #[test]
    fn the_flow_times_with_its_own_knobs_on_the_timing_steps_only() {
        let t = flow_text(
            &[PathBuf::from("/l/hd.sclib")],
            Path::new("/d/placed.def"),
            Path::new("/d/flow.sdc"),
            &wire(),
        )
        .unwrap();
        let v: toml::Value = toml::from_str(&t).unwrap();
        let steps = v["step"].as_array().unwrap();
        let names: Vec<&str> = steps
            .iter()
            .map(|s| s["command"].as_str().unwrap())
            .collect();
        assert_eq!(
            names,
            [
                "lib.load",
                "io.read_def",
                "io.read_sdc",
                "place.check",
                "io.write_def",
                "timing.report",
                "timing.drc"
            ]
        );
        assert_eq!(steps[1]["params"]["def"].as_str(), Some("/d/placed.def"));
        assert_eq!(steps[2]["params"]["files"][0].as_str(), Some("/d/flow.sdc"));
        assert_eq!(steps[3]["params"]["require"].as_str(), Some("report"));
        assert_eq!(steps[4]["params"]["out"].as_str(), Some(SCORED_DEF));
        assert_eq!(steps[5]["params"]["out_dir"].as_str(), Some(REPORT_DIR));
        assert_eq!(steps[6]["params"]["nets"].as_str(), Some("all"));
        for (i, s) in steps.iter().enumerate() {
            let knobs = s.get("knobs");
            if i < 5 {
                assert!(knobs.is_none(), "step {i} has knobs: {t}");
                continue;
            }
            let k = knobs.unwrap();
            assert_eq!(k["timing.delay_calc"].as_str(), Some("correlate"));
            assert_eq!(k["timing.wire"].as_str(), Some("steiner"));
            assert_eq!(k["wire.signal_r_kohm_per_um"].as_float(), Some(1.0e-3));
            assert_eq!(k["wire.signal_c_ff_per_um"].as_float(), Some(0.17));
            assert_eq!(k["wire.clock_r_kohm_per_um"].as_float(), Some(2.0e-4));
            assert_eq!(k["wire.clock_c_ff_per_um"].as_float(), Some(0.21));
        }
    }

    /// The script reads every file, sources the platform RC before the estimate, turns off the
    /// recovery and removal checks before any timing and prints the three lines.
    #[test]
    fn the_openroad_script_estimates_the_placement_parasitics_with_the_platform_rc() {
        let files = OpenroadFiles {
            lefs: vec!["/k/t.tlef".into(), "/k/a.lef".into(), "/k/b.lef".into()],
            libertys: vec!["/k/hd.lib".into()],
            set_rc: "/o/setRC.tcl".into(),
        };
        let t = openroad_script(&files, Path::new("/d/x.def"), Path::new("/d/x.sdc"));
        assert!(
            t.starts_with(
                "read_lef /k/t.tlef\nread_lef /k/a.lef\nread_lef /k/b.lef\n\
                 read_liberty /k/hd.lib\nread_def /d/x.def\nread_sdc /d/x.sdc\n\
                 source /o/setRC.tcl\nset sta_recovery_removal_checks_enabled 0\n\
                 estimate_parasitics -placement\nproc sc_report"
            ),
            "{t}"
        );
        assert!(t.contains("\nsc_report eval\n"), "{t}");
        assert!(
            t.contains("puts \"SETUP wns [sta::time_sta_ui [sta::worst_slack_cmd max]] tns [sta::time_sta_ui [sta::total_negative_slack_cmd max]] violators [sta::endpoint_violation_count max]\""),
            "{t}"
        );
        assert!(
            t.contains("puts \"DRC transition [sta::max_slew_violation_count] capacitance [sta::max_capacitance_violation_count] fanout [sta::max_fanout_violation_count]\""),
            "{t}"
        );
    }

    const OR_LOG: &str = "[INFO ODB-0128] Design: x\n\
        METRIC eval cells 15042 hpwl_dbu 191622669.5\n\
        SETUP wns -0.1250 tns -3.5 violators 12\n\
        DRC transition 7 capacitance 3 fanout 0\n";

    /// The lines are read and the times scaled to ns; a missing line is an error.
    #[test]
    fn the_openroad_log_is_parsed() {
        let s = parse_openroad(OR_LOG, 1.0).unwrap();
        assert_eq!(s.cells, 15042);
        assert_eq!(s.hpwl_dbu, 191_622_669.5);
        assert_eq!(s.setup.wns_ns, -0.125);
        assert_eq!(s.setup.tns_ns, -3.5);
        assert_eq!(s.setup.violating_endpoints, 12);
        assert_eq!(
            s.drc,
            Drc {
                transition: 7,
                capacitance: 3,
                fanout: 0
            }
        );
        let ps = parse_openroad(OR_LOG, 0.001).unwrap();
        assert!((ps.setup.wns_ns + 0.000_125).abs() < 1e-15);
        assert!((ps.setup.tns_ns + 0.0035).abs() < 1e-15);
        for drop in ["METRIC", "SETUP", "DRC"] {
            let log: String = OR_LOG
                .lines()
                .filter(|l| !l.starts_with(drop))
                .flat_map(|l| [l, "\n"])
                .collect();
            assert!(parse_openroad(&log, 1.0).is_err(), "{drop}");
        }
    }

    /// The counts of `timing.drc` come from its printed output after the diagnostics.
    #[test]
    fn the_drc_counts_are_read_from_the_printed_output() {
        let log = "✓ drc\nwarning[TIM0708]: 3 pins\n{\n  \"nets\": \"all\",\n  \
            \"transition\": { \"checked\": 10, \"violations\": 3 },\n  \
            \"capacitance\": { \"checked\": 9, \"violations\": 2 },\n  \
            \"fanout\": { \"checked\": 0, \"violations\": 0 },\n  \"violations\": []\n}\n";
        assert_eq!(
            parse_drc(log).unwrap(),
            Drc {
                transition: 3,
                capacitance: 2,
                fanout: 0
            }
        );
        assert!(parse_drc("✓ drc\n").is_err());
        let e = parse_drc("{\n  \"transition\": {}\n}\n")
            .unwrap_err()
            .to_string();
        assert!(e.contains("no `transition.violations`"), "{e}");
    }

    /// The setup row of the summary, in ns.
    #[test]
    fn the_setup_numbers_come_from_the_total_row() {
        let summary = "Endpoints: 4\nTimed: setup 4, hold 4\nNot timed: setup 0, hold 0\n\nSetup\n\
            Group Class WNS (ps) TNS (ps) Violators\nclk all -125.0 -300.0 2\n\
            (total)  all  -125.0  -300.0  2\n\nHold\n(total)  all  10.0  0.0  0\n";
        let s = parse_report(summary).unwrap();
        assert_eq!(s.wns_ns, -0.125);
        assert_eq!(s.tns_ns, -0.3);
        assert_eq!(s.violating_endpoints, 2);
        assert!(parse_report("Endpoints: 4\n").is_err());
    }

    const LIB: &str = r#"library (t) {
  cell (buf_1) {
    area : 3.75;
    pin (A) { direction : input; }
    pin (X) { direction : output; function : "(A)"; }
  }
  cell (inv_1) {
    area : 3.75;
    pin (A) { direction : input; }
    pin (Y) { direction : output; function : "(!A)"; }
  }
  cell (and2_1) {
    area : 6.25;
    pin (A) { direction : input; }
    pin (B) { direction : input; }
    pin (X) { direction : output; function : "(A&B)"; }
  }
  cell (dff_1) {
    area : 20.0;
    ff (IQ, IQN) { clocked_on : "CLK"; next_state : "D"; }
    pin (D) { direction : input; }
    pin (Q) { direction : output; function : "IQ"; }
  }
  cell (ebuf_1) {
    area : 5.0;
    pin (A) { direction : input; }
    pin (Z) { direction : output; function : "A"; three_state : "!TE"; }
  }
}
"#;

    /// A buffer has one input, one output that follows it and no state; an inverter, a gate, a
    /// flop and a tri-state driver are not buffers.
    #[test]
    fn buffers_are_found_by_their_function() {
        let (lib, _) = sc_io::liberty::read(LIB.as_bytes(), "t.lib").unwrap();
        let bufs: Vec<&str> = lib
            .cells
            .iter()
            .filter(|c| is_buffer(c))
            .map(|c| c.name.as_str())
            .collect();
        assert_eq!(bufs, ["buf_1"]);
    }

    /// Cells, buffers and area of the written DEF; a master that is no Liberty cell counts as a
    /// physical-only cell without area; a section without its end is an error.
    #[test]
    fn the_cells_of_the_written_def_are_counted() {
        let mut cells = LibCells::new();
        crate::synth_area::liberty_cells(LIB, &mut cells);
        let buffers: BTreeSet<String> = ["buf_1".to_owned()].into();
        let def = "DESIGN t ;\nCOMPONENTS 4 ;\n- u1 buf_1 + PLACED ( 0 0 ) N ;\n\
            - u2 and2_1\n  + PLACED ( 10 0 ) FS ;\n- u3 buf_1 + PLACED ( 20 0 ) N ;\n\
            - tap tap_1 + FIXED ( 30 0 ) N ;\nEND COMPONENTS\nPINS 0 ;\nEND PINS\n";
        let c = def_cells(def, &cells, &buffers).unwrap();
        assert_eq!(c.cells, 4);
        assert_eq!(c.buffers, 2);
        assert_eq!(c.physical_only, 1);
        assert!((c.area_um2 - 13.75).abs() < 1e-12);
        assert!(def_cells("COMPONENTS 1 ;\n- u1 buf_1 ;\n", &cells, &buffers).is_err());
        assert!(def_cells("DESIGN t ;\n", &cells, &buffers).is_err());
    }

    fn score() -> Score {
        Score {
            hpwl_dbu: 1000.5,
            cells: CellCounts {
                cells: 100,
                buffers: 5,
                physical_only: 0,
                area_um2: 1.0,
            },
            setup: Setup {
                wns_ns: -0.2,
                tns_ns: -5.0,
                violating_endpoints: 40,
            },
            drc: Drc {
                transition: 50,
                capacitance: 10,
                fanout: 0,
            },
        }
    }

    fn or_score() -> OpenroadScore {
        let s = score();
        OpenroadScore {
            hpwl_dbu: s.hpwl_dbu,
            cells: s.cells.cells,
            setup: s.setup,
            drc: s.drc,
            wall_s: 1.0,
            cpu_s: 1.0,
            max_rss_mib: 100,
        }
    }

    /// Equal numbers agree; each number beyond its tolerance is named, one just inside it is
    /// not. A mutation that compares the wrong pair or widens a tolerance fails.
    #[test]
    fn each_number_is_compared_with_its_tolerance() {
        let all = compare(&score(), &or_score());
        assert_eq!(all.len(), TOLERANCES.len());
        assert!(all.iter().all(|a| a.agrees), "{all:?}");
        let off = |f: &dyn Fn(&mut OpenroadScore)| {
            let mut o = or_score();
            f(&mut o);
            compare(&score(), &o)
                .into_iter()
                .filter(|a| !a.agrees)
                .map(|a| a.metric)
                .collect::<Vec<_>>()
        };
        assert_eq!(off(&|o| o.hpwl_dbu += 1.0), ["hpwl_dbu"]);
        assert_eq!(off(&|o| o.hpwl_dbu += 0.5), Vec::<String>::new());
        assert_eq!(off(&|o| o.cells += 1), ["cells"]);
        // WNS: the absolute floor of 0.01 ns is above 3 % of 0.2 ns; 3 % of 1 ns is 0.03 ns.
        assert_eq!(off(&|o| o.setup.wns_ns = -0.209), Vec::<String>::new());
        assert_eq!(off(&|o| o.setup.wns_ns = -0.211), ["wns_ns"]);
        let wns = |s: f64, o: f64| {
            let mut a = score();
            a.setup.wns_ns = s;
            let b = OpenroadScore {
                setup: Setup {
                    wns_ns: o,
                    ..a.setup
                },
                ..or_score()
            };
            compare(&a, &b)[2].agrees
        };
        assert!(wns(-1.029, -1.0));
        assert!(!wns(-1.031, -1.0));
        // TNS: 2 % of 5 ns.
        assert_eq!(off(&|o| o.setup.tns_ns = -5.09), Vec::<String>::new());
        assert_eq!(off(&|o| o.setup.tns_ns = -5.11), ["tns_ns"]);
        // Violating endpoints: the floor of 2 is above 1 % of 40.
        assert_eq!(
            off(&|o| o.setup.violating_endpoints = 42),
            Vec::<String>::new()
        );
        assert_eq!(
            off(&|o| o.setup.violating_endpoints = 43),
            ["violating_endpoints"]
        );
        assert_eq!(off(&|o| o.drc.transition = 60), ["transition_violations"]);
        assert_eq!(off(&|o| o.drc.capacitance = 13), ["capacitance_violations"]);
        assert_eq!(off(&|o| o.drc.fanout = 3), ["fanout_violations"]);
        // Only the wirelength, the cells and the setup numbers decide.
        let gated: Vec<&str> = TOLERANCES
            .iter()
            .filter(|(_, t)| t.gated)
            .map(|(m, _)| *m)
            .collect();
        assert_eq!(
            gated,
            [
                "hpwl_dbu",
                "cells",
                "wns_ns",
                "tns_ns",
                "violating_endpoints"
            ]
        );
        let a = &compare(
            &score(),
            &OpenroadScore {
                hpwl_dbu: 990.5,
                ..or_score()
            },
        )[0];
        assert_eq!((a.sc, a.openroad, a.delta), (1000.5, 990.5, 10.0));
    }

    fn results(agreement: Vec<Agreement>) -> Results {
        Results {
            schema_version: SCHEMA_VERSION,
            kit: "sky130".into(),
            sdc: "/d/flow.sdc".into(),
            sdc_sha256: "00".into(),
            siliconcraft_commit: "abc".into(),
            threads: 8,
            wire: wire(),
            load_average_start: "1.0 1.0 1.0".into(),
            load_average_end: "1.0 1.0 1.0".into(),
            openroad: Some("6556255".into()),
            tolerances: TOLERANCES
                .iter()
                .map(|(m, t)| ((*m).to_owned(), *t))
                .collect(),
            rows: vec![Row {
                name: "ours".into(),
                def: "/d/placed.def".into(),
                def_sha256: "11".into(),
                score: score(),
                wall_s: 2.5,
                cpu_s: 3.0,
                max_rss_mib: 120,
                sampled_peak_mib: 130,
                openroad: Some(or_score()),
                agreement,
            }],
        }
    }

    /// The file reads back to the same rows, one per placement, with the score fields at the
    /// top level of the row.
    #[test]
    fn the_result_file_round_trips() {
        let r = results(compare(&score(), &or_score()));
        let text = serde_json::to_string_pretty(&r).unwrap();
        let v: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(v["rows"][0]["hpwl_dbu"].as_f64(), Some(1000.5));
        assert_eq!(
            v["rows"][0]["setup"]["violating_endpoints"].as_u64(),
            Some(40)
        );
        assert_eq!(v["rows"][0]["openroad"]["cells"].as_u64(), Some(100));
        let back: Results = serde_json::from_str(&text).unwrap();
        assert_eq!(back, r);
    }

    /// A differing number is listed by placement and metric and printed with both values.
    #[test]
    fn a_difference_is_named_and_printed() {
        assert_eq!(
            disagreements(&results(compare(&score(), &or_score()))),
            Vec::<String>::new()
        );
        let o = OpenroadScore {
            cells: 99,
            ..or_score()
        };
        let r = results(compare(&score(), &o));
        assert_eq!(disagreements(&r), ["ours: cells"]);
        let t = table(&r);
        assert!(
            t.contains("  differs: cells sc 100 OpenROAD 99 (delta 1"),
            "{t}"
        );
        assert!(t.contains("  OpenROAD"), "{t}");
        // A design rule count is printed but does not fail.
        let o = OpenroadScore {
            drc: Drc {
                transition: 500,
                ..or_score().drc
            },
            ..or_score()
        };
        let r = results(compare(&score(), &o));
        assert_eq!(disagreements(&r), Vec::<String>::new());
        let t = table(&r);
        assert!(
            t.contains("  differs (not gated): transition_violations sc 50 OpenROAD 500"),
            "{t}"
        );
    }
}
