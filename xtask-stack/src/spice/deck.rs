//! The deck of one stage: a driver cell with a linear input ramp and an RC load, and the
//! reading of what ngspice measured.
//!
//! One writer serves `bench spice` and `bench timing-spice`. The text is a function of the
//! inputs only: floats are written in their shortest round-trip form and nodes in index order,
//! so equal inputs give equal bytes.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};
use sc_timing::Rf;
use sc_timing::delay::PinThr;

use super::Network;
use super::pdk::Pdk;

/// The time before the input ramp starts, in ps.
pub const START_PS: f64 = 200.0;
/// The wall time of one deck in seconds; a run past it is stopped and counts as a failure.
pub const RUN_LIMIT_S: u64 = 300;
/// The largest time step of a run in ps (the step is also at most a fiftieth of the input slew).
pub const MAX_STEP_PS: f64 = 0.5;

/// What a deck simulates.
#[derive(Clone)]
pub struct Deck<'a> {
    /// The first comment line.
    pub title: String,
    /// The PDK: models, supply, header lines.
    pub pdk: &'a Pdk,
    /// The cell name (the subcircuit).
    pub cell: String,
    /// The file with the subcircuit of the cell.
    pub cell_file: PathBuf,
    /// The pins of the subcircuit, in order.
    pub pins: Vec<String>,
    /// The switching input pin.
    pub from: String,
    /// The output pin.
    pub to: String,
    /// The other pins, 0 or 1 for the rail.
    pub side: BTreeMap<String, u8>,
    /// The edge at the input pin.
    pub in_edge: Rf,
    /// The edge at the output pin.
    pub out_edge: Rf,
    /// The slew of the input ramp between the slew thresholds, in ps.
    pub in_slew_ps: f64,
    /// The thresholds of the input pin.
    pub in_thr: PinThr,
    /// The thresholds of the output pin.
    pub out_thr: PinThr,
    /// A resistance in series with the output in kOhm (the calibration of `bench spice`), 0 for
    /// none.
    pub series_k: f64,
    /// The network of the load from the output pin (node 0).
    pub net: Network,
    /// The pin capacitance in fF by node.
    pub pin_c: Vec<f64>,
    /// The nodes whose waveform is measured.
    pub probes: Vec<usize>,
    /// An upper bound of the time the output needs after the input, in ps.
    pub span_ps: f64,
    /// The factor on the largest time step (1 for the normal run, 0.1 for the re-run).
    pub step_scale: f64,
    /// Easier operating point: `gmin` and `rshunt` options. Used after a run failed.
    pub robust: bool,
}

/// The ramp end points and thresholds of `d`: (start level, end level, full ramp time in ps).
fn ramp(d: &Deck<'_>) -> (f64, f64, f64) {
    let e = d.in_edge.idx();
    let span = (d.in_thr.slew_upper[e] - d.in_thr.slew_lower[e]) / 100.0;
    let full = d.in_slew_ps * d.in_thr.derate / span;
    let vdd = d.pdk.vdd();
    if d.in_edge == Rf::Rise {
        (0.0, vdd, full)
    } else {
        (vdd, 0.0, full)
    }
}

/// The largest time step of the run in ps.
#[must_use]
pub fn max_step_ps(in_slew_ps: f64, scale: f64) -> f64 {
    (MAX_STEP_PS.min(in_slew_ps / 50.0)).max(0.005) * scale
}

/// The text of the deck.
///
/// # Errors
/// A pin of the subcircuit that is neither the input, the output, a supply nor in `side`.
pub fn text(d: &Deck<'_>) -> Result<String> {
    let vdd = d.pdk.vdd();
    let (v0, v1, full) = ramp(d);
    let mut s = format!("* {}\n", d.title);
    s.push_str(&d.pdk.header());
    writeln!(s, ".include \"{}\"", d.cell_file.display())?;
    if d.robust {
        s.push_str(".option gmin=1e-15 rshunt=1e8\n");
    }
    writeln!(s, "VDD VPWR 0 {vdd}\nVSS VGND 0 0")?;
    writeln!(
        s,
        "VIN drv_in 0 PWL(0 {v0} {START_PS}p {v0} {}p {v1})",
        START_PS + full
    )?;
    let mut inst = String::from("X0");
    for p in &d.pins {
        let node: &str = if *p == d.from {
            "drv_in"
        } else if *p == d.to {
            "drv_o"
        } else if let Some(n) = d.pdk.supply_node(p) {
            n
        } else if let Some(v) = d.side.get(p) {
            if *v == 0 { "VGND" } else { "VPWR" }
        } else {
            bail!("{}: pin {p} of {} has no value", d.title, d.cell);
        };
        write!(inst, " {node}")?;
    }
    writeln!(s, "{inst} {}", d.cell)?;
    writeln!(s, "RS drv_o n0 {}k", d.series_k.max(1e-6))?;
    for (i, (a, b, r)) in d.net.res.iter().enumerate() {
        writeln!(s, "R{i} n{a} n{b} {}k", r.max(1e-6))?;
    }
    for (n, (w, p)) in d.net.wire_c.iter().zip(&d.pin_c).enumerate() {
        let c = w + p;
        if c > 0.0 {
            writeln!(s, "C{n} n{n} 0 {c}f")?;
        }
    }
    // The state before the edge, so that the operating point does not depend on a search.
    let init = if d.out_edge == Rf::Rise { 0.0 } else { vdd };
    let mut nodeset = format!(".nodeset v(drv_o)={init}");
    for n in 0..d.net.node_count {
        write!(nodeset, " v(n{n})={init}")?;
    }
    writeln!(s, "{nodeset}")?;
    let stop = START_PS + full + 4.0 * d.span_ps;
    let step = max_step_ps(d.in_slew_ps, d.step_scale);
    writeln!(s, ".tran {step}p {stop}p 0 {step}p")?;
    s.push_str(".control\nrun\n");
    let i_rf = if d.in_edge == Rf::Rise {
        "rise"
    } else {
        "fall"
    };
    let o_rf = if d.out_edge == Rf::Rise {
        "rise"
    } else {
        "fall"
    };
    let ie = d.in_edge.idx();
    writeln!(
        s,
        "meas tran tin when v(drv_in)={} {i_rf}=1",
        vdd * d.in_thr.input[ie] / 100.0
    )?;
    let oe = d.out_edge.idx();
    for &p in &d.probes {
        for (k, pct) in [
            ("th", d.out_thr.output[oe]),
            ("lo", d.out_thr.slew_lower[oe]),
            ("hi", d.out_thr.slew_upper[oe]),
        ] {
            writeln!(
                s,
                "meas tran t{p}_{k} when v(n{p})={} {o_rf}=1",
                vdd * pct / 100.0
            )?;
        }
    }
    s.push_str(".endc\n.end\n");
    Ok(s)
}

/// The values of the `name = value` lines of an ngspice log, names in lower case, in ps.
#[must_use]
pub fn parse_measures(log: &str) -> BTreeMap<String, f64> {
    let mut vals = BTreeMap::new();
    for line in log.lines() {
        let mut w = line.split_whitespace();
        if let (Some(k), Some("="), Some(v)) = (w.next(), w.next(), w.next())
            && let Ok(v) = v.parse::<f64>()
        {
            vals.insert(k.to_ascii_lowercase(), v * 1e12);
        }
    }
    vals
}

/// Why a run gave no number, from its log, in a few words.
#[must_use]
pub fn failure_reason(log: &str) -> String {
    for (needle, why) in [
        ("time limit", "ngspice stopped at the time limit"),
        ("Timestep too small", "transient: time step too small"),
        ("singular matrix", "singular matrix"),
        (
            "no convergence in DC",
            "DC operating point did not converge",
        ),
        ("Too many iterations without convergence", "DC iterations"),
        ("Could not find OSDI", "OSDI library not found"),
        ("pre_osdi", "OSDI library did not load"),
        ("Error", "ngspice error"),
    ] {
        if log.contains(needle) {
            return why.to_owned();
        }
    }
    "no crossing of a threshold".to_owned()
}

/// One crossing set: the delay from the input threshold and the slew at one probe.
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Crossing {
    /// The output threshold crossing less the input threshold crossing, in ps.
    pub t: f64,
    /// The time between the slew thresholds over the derate, in ps.
    pub slew: f64,
}

/// What a deck gave: a crossing per probe, in the order of `Deck::probes`.
///
/// # Errors
/// The run produced no number for a probe; the message holds the reason.
pub fn crossings(d: &Deck<'_>, log: &str) -> Result<Vec<Crossing>> {
    let vals = parse_measures(log);
    let get = |k: &str| -> Result<f64> {
        vals.get(k)
            .copied()
            .with_context(|| format!("{}: {}", d.title, failure_reason(log)))
    };
    let tin = get("tin")?;
    d.probes
        .iter()
        .map(|&p| {
            Ok(Crossing {
                t: get(&format!("t{p}_th"))? - tin,
                slew: (get(&format!("t{p}_hi"))? - get(&format!("t{p}_lo"))?).abs()
                    / d.out_thr.derate,
            })
        })
        .collect()
}

/// Writes the deck to `<dir>/<tag>.sp`, runs ngspice on it and writes the log to
/// `<dir>/<tag>.log`; returns the log.
///
/// # Errors
/// The deck cannot be written or ngspice cannot be started.
pub fn run(ngspice: &Path, dir: &Path, tag: &str, deck: &str) -> Result<String> {
    use std::process::Stdio;
    use std::time::{Duration, Instant};
    let path = dir.join(format!("{tag}.sp"));
    std::fs::write(&path, deck).with_context(|| path.display().to_string())?;
    let log_path = dir.join(format!("{tag}.log"));
    let log_file = std::fs::File::create(&log_path)?;
    let mut child = Command::new(ngspice)
        .arg("-b")
        .arg(&path)
        .current_dir(dir)
        .stdout(Stdio::from(log_file.try_clone()?))
        .stderr(Stdio::from(log_file))
        .spawn()
        .context("ngspice")?;
    let start = Instant::now();
    let mut timed_out = false;
    loop {
        if child.try_wait()?.is_some() {
            break;
        }
        if start.elapsed() > Duration::from_secs(RUN_LIMIT_S) {
            // Only this child: it is ours.
            child.kill()?;
            child.wait()?;
            timed_out = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let mut log = String::from_utf8_lossy(&std::fs::read(&log_path)?).into_owned();
    if timed_out {
        log.push_str("\nngspice stopped: time limit\n");
        std::fs::write(&log_path, &log)?;
    }
    Ok(log)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn measures_come_in_ps_and_lower_case() {
        let log = "noise\nTIN  =  1.5e-10 targ= 1\nT0_th = 2.5e-10\nx = y\n";
        let v = parse_measures(log);
        assert!((v["tin"] - 150.0).abs() < 1e-9);
        assert!((v["t0_th"] - 250.0).abs() < 1e-9);
        assert_eq!(v.len(), 2);
    }

    #[test]
    fn a_failed_run_says_why() {
        assert_eq!(
            failure_reason("doAnalyses: TRAN:  Timestep too small; time = 1e-10"),
            "transient: time step too small"
        );
        assert_eq!(failure_reason("nothing"), "no crossing of a threshold");
    }

    #[test]
    fn the_step_is_at_most_half_a_ps_and_a_fiftieth_of_the_slew() {
        assert!((max_step_ps(100.0, 1.0) - 0.5).abs() < 1e-12);
        assert!((max_step_ps(10.0, 1.0) - 0.2).abs() < 1e-12);
        assert!((max_step_ps(10.0, 0.1) - 0.02).abs() < 1e-12);
    }
}
