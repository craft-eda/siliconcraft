//! `cargo xtask bench timing-correlate --placed DIR --bound`: the sizing model of `sc-size`
//! against the timer and the judge on one placed netlist.
//!
//! The model is built from the fitted Liberty lines (`sc_size::Group`), the Steiner trees of the
//! timer (`Timer::net_parasitics`) and the sizes of the netlist. No solver runs: the table says
//! how far the model is from the timer and from the judge on our own sizes, per stage (a cell
//! with the arrivals and slews of the timer at its inputs, a wire with the sink loads of the
//! model) and per endpoint (the model's arrival through the whole cone). A bound is claimed in
//! this model only, so this distance is printed first.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::Path;

use anyhow::{Context, Result};
use sc_cmd_timing::size_input::{SizeInput, read_size_input};
use sc_size::network::NONE;
use sc_size::{Model, Network, Timing};

use super::stats::{median, quantile, spearman};

/// Endpoints below this slack (ps) on either side are the critical set of the rank correlation.
const NEAR_PS: f64 = 1000.0;
/// The size of the worst lists.
const WORST: usize = 20;

/// The `--set` lines of the reader: the timer knobs of `placed` and the `synth.dont_use` of the
/// run (the sizes the repair may choose from).
pub(crate) fn reader_sets(sets_txt: &str, timer: Vec<String>) -> Vec<String> {
    let mut v = timer;
    let mut lines = sets_txt.lines();
    while let Some(l) = lines.next() {
        if l == "--set"
            && let Some(kv) = lines.next()
            && kv.starts_with("synth.dont_use=")
        {
            v.push(kv.to_owned());
        }
    }
    v
}

fn max_finite(a: [f64; 2]) -> f64 {
    a.iter()
        .copied()
        .filter(|v| v.is_finite())
        .fold(f64::NAN, |m, v| if m.is_nan() || v > m { v } else { m })
}

/// Percentiles of an error list: `(count, p5, median, p95)`.
#[derive(Debug, PartialEq)]
pub(crate) struct Dist {
    pub n: usize,
    pub p5: f64,
    pub median: f64,
    pub p95: f64,
}

pub(crate) fn dist(v: &[f64]) -> Dist {
    Dist {
        n: v.len(),
        p5: quantile(v, 0.05).unwrap_or(f64::NAN),
        median: median(v).unwrap_or(f64::NAN),
        p95: quantile(v, 0.95).unwrap_or(f64::NAN),
    }
}

fn row(s: &mut String, what: &str, d: &Dist) {
    let _ = writeln!(
        s,
        "  {what:<34} n {:>6}  p5 {:>8.1}  median {:>8.1}  p95 {:>8.1}",
        d.n, d.p5, d.median, d.p95
    );
}

/// The stage errors of one model, in ps: model minus timer.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct Stages {
    /// A cell with the timer's input arrivals and slews: arrival at its output.
    pub cell: Vec<f64>,
    /// A cell: output slew.
    pub cell_slew: Vec<f64>,
    /// A wire: the Elmore delay of the model against the arrival difference of the timer.
    pub wire: Vec<f64>,
}

/// The stage errors of `net` in `model` on the sizes it has.
pub(crate) fn stage_errors(net: &Network, timer: &Timing, model: Model) -> Stages {
    let sizes = net.sizes();
    let loads = net.loads(model, &sizes);
    let mut out = Stages::default();
    let mut net_of = vec![NONE; net.pins.len()];
    for (n, nt) in net.nets.iter().enumerate() {
        net_of[nt.driver as usize] = u32::try_from(n).unwrap_or(NONE);
        let d = nt.driver as usize;
        for (k, &s) in nt.sinks.iter().enumerate() {
            for e in 0..2 {
                let t = timer.arrival[s as usize][e] - timer.arrival[d][e];
                if t.is_finite() {
                    out.wire.push(loads[n].1[k] - t);
                }
            }
        }
    }
    for (p, pin) in net.pins.iter().enumerate() {
        let n = net_of[p];
        if n == NONE || pin.cell == NONE {
            continue;
        }
        let (a, s) = net.eval_out(
            model,
            &sizes,
            pin.cell,
            pin.pin,
            loads[n as usize].0,
            &|i| Some((timer.arrival[i as usize], timer.slew[i as usize])),
        );
        for e in 0..2 {
            let (ta, ts) = (timer.arrival[p][e], timer.slew[p][e]);
            if a[e].is_finite() && ta.is_finite() {
                out.cell.push(a[e] - ta);
            }
            if s[e].is_finite() && ts.is_finite() {
                out.cell_slew.push(s[e] - ts);
            }
        }
    }
    out
}

/// One endpoint in the model.
#[derive(Debug, Clone)]
pub(crate) struct EndErr {
    pub name: String,
    pub timer_slack: f64,
    pub model_slack: f64,
    pub err: f64,
    /// The error over the arrival of the timer.
    pub rel: f64,
}

/// The model's arrival at every endpoint of the network, as a slack (the timer's required time
/// kept: `slack - error`) and the error.
pub(crate) fn endpoint_errors(input: &SizeInput, model: Model) -> Result<Vec<EndErr>> {
    let t = input
        .network
        .time(model, &input.network.sizes())
        .map_err(|d| anyhow::anyhow!("{}: {}", d.code().as_str(), d.message))?;
    let mut out = Vec::new();
    for e in &input.endpoints {
        if e.pin == NONE {
            continue;
        }
        let (m, tm) = (
            max_finite(t.arrival[e.pin as usize]),
            max_finite(input.timer.arrival[e.pin as usize]),
        );
        if m.is_finite() && tm.is_finite() {
            out.push(EndErr {
                name: e.name.clone(),
                timer_slack: e.slack,
                model_slack: e.slack - (m - tm),
                err: m - tm,
                rel: (m - tm) / tm,
            });
        }
    }
    Ok(out)
}

/// The error of one model against the tables at their nodes, over every group of the network:
/// model minus table, in ps and relative.
pub(crate) fn fit_errors(net: &Network, model: Model) -> String {
    let mut s = String::new();
    let mut all = sc_size::TableErrors::default();
    for g in &net.groups {
        let e = &g.table_err[model.idx()];
        all.delay_ps.extend_from_slice(&e.delay_ps);
        all.delay_rel.extend_from_slice(&e.delay_rel);
        all.slew_ps.extend_from_slice(&e.slew_ps);
        all.slew_rel.extend_from_slice(&e.slew_rel);
    }
    let _ = writeln!(
        s,
        "model {} against the tables at their nodes (model minus table)",
        model.name()
    );
    let mut line = |what: &str, v: &[f64], unit: &str| {
        let d = dist(v);
        let (lo, hi) = (
            v.iter().copied().fold(f64::INFINITY, f64::min),
            v.iter().copied().fold(f64::NEG_INFINITY, f64::max),
        );
        let _ = writeln!(
            s,
            "  {what:<24} n {:>7}  p5 {:>8.3}  median {:>8.3}  p95 {:>8.3}  min {lo:>8.3}  max {hi:>8.3} {unit}",
            d.n, d.p5, d.median, d.p95
        );
    };
    line("cell delay", &all.delay_ps, "ps");
    line("cell delay, relative", &all.delay_rel, "");
    line("output slew", &all.slew_ps, "ps");
    line("output slew, relative", &all.slew_rel, "");
    s
}

/// The table of one model on one netlist.
#[allow(clippy::many_single_char_names, reason = "the names of the statistics")]
pub(crate) fn render(
    input: &SizeInput,
    judge: Option<&BTreeMap<String, f64>>,
    model: Model,
) -> Result<String> {
    let mut s = String::new();
    let st = stage_errors(&input.network, &input.timer, model);
    let ends = endpoint_errors(input, model)?;
    let _ = writeln!(s, "model {} (model minus timer, ps)", model.name());
    row(&mut s, "cell stage, arrival at the output", &dist(&st.cell));
    row(&mut s, "cell stage, output slew", &dist(&st.cell_slew));
    row(&mut s, "wire stage, Elmore against timer", &dist(&st.wire));
    let errs: Vec<f64> = ends.iter().map(|e| e.err).collect();
    row(&mut s, "endpoint, arrival of the cone", &dist(&errs));
    let pct: Vec<f64> = ends.iter().map(|e| 100.0 * e.rel).collect();
    row(&mut s, "endpoint, percent of the timer", &dist(&pct));
    let mut worst: Vec<&EndErr> = ends.iter().collect();
    worst.sort_by(|a, b| {
        a.timer_slack
            .total_cmp(&b.timer_slack)
            .then_with(|| a.name.cmp(&b.name))
    });
    let w: Vec<f64> = worst.iter().take(WORST).map(|e| e.err).collect();
    row(&mut s, "endpoint, the 20 worst by the timer", &dist(&w));
    let wns = |f: fn(&EndErr) -> f64| ends.iter().map(f).fold(f64::INFINITY, f64::min);
    let _ = writeln!(
        s,
        "  worst slack (ps): timer {:.1}, model {:.1}",
        wns(|e| e.timer_slack),
        wns(|e| e.model_slack)
    );
    let near = |pairs: &[(f64, f64)]| {
        let (a, b): (Vec<f64>, Vec<f64>) = pairs
            .iter()
            .filter(|(x, y)| x.min(*y) < NEAR_PS)
            .copied()
            .unzip();
        (spearman(&a, &b), a.len())
    };
    let (rho, n) = near(
        &ends
            .iter()
            .map(|e| (e.model_slack, e.timer_slack))
            .collect::<Vec<_>>(),
    );
    let _ = writeln!(
        s,
        "  Spearman rho model against timer over {n} endpoints below {NEAR_PS} ps: {}",
        rho.map_or_else(|| "none".to_owned(), |r| format!("{r:.3}"))
    );
    if let Some(j) = judge {
        let m: Vec<(&EndErr, f64)> = ends
            .iter()
            .filter_map(|e| j.get(&e.name).map(|&v| (e, v)))
            .collect();
        let d: Vec<f64> = m.iter().map(|(e, v)| e.model_slack - v).collect();
        row(&mut s, "endpoint slack, model minus judge", &dist(&d));
        let mut by_judge: Vec<&(&EndErr, f64)> = m.iter().collect();
        by_judge.sort_by(|a, b| a.1.total_cmp(&b.1).then_with(|| a.0.name.cmp(&b.0.name)));
        let w: Vec<f64> = by_judge
            .iter()
            .take(WORST)
            .map(|(e, v)| e.model_slack - v)
            .collect();
        row(&mut s, "  the 20 worst by the judge", &dist(&w));
        let jw = m.iter().map(|(_, v)| *v).fold(f64::INFINITY, f64::min);
        let _ = writeln!(s, "  worst slack (ps): judge {jw:.1}");
        let (rho, n) = near(
            &m.iter()
                .map(|(e, v)| (e.model_slack, *v))
                .collect::<Vec<_>>(),
        );
        let _ = writeln!(
            s,
            "  Spearman rho model against judge over {n} endpoints below {NEAR_PS} ps: {}",
            rho.map_or_else(|| "none".to_owned(), |r| format!("{r:.3}"))
        );
    }
    Ok(s)
}

/// Reads `ckpt` and prints the model against the timer (and the judge when given).
///
/// # Errors
/// The checkpoint does not load, or the model has a loop.
pub(crate) fn report(
    label: &str,
    ckpt: &Path,
    scratch: &Path,
    sets: &[String],
    judge: Option<&BTreeMap<String, f64>>,
) -> Result<()> {
    std::fs::create_dir_all(scratch)?;
    let input = read_size_input(&sc_app::harness_host(), ckpt, scratch, sets)
        .map_err(|d| anyhow::anyhow!("{}: {}", d.code().as_str(), d.message))
        .with_context(|| ckpt.display().to_string())?;
    let n = &input.network;
    println!("== {label}: {}", ckpt.display());
    println!(
        "network: {} cells ({} in a group of several sizes, {} fixed or left out), {} groups, {} nets, {} pins, {} endpoints ({} in it)",
        n.cells.len(),
        input.sizable_cells,
        input.fixed_cells,
        n.groups.len(),
        n.nets.len(),
        n.pins.len(),
        input.endpoints.len(),
        input.endpoints.iter().filter(|e| e.pin != NONE).count()
    );
    if !input.fixed_by_master.is_empty() {
        let top: Vec<String> = input
            .fixed_by_master
            .iter()
            .take(8)
            .map(|(m, c)| format!("{m} {c}"))
            .collect();
        println!("cells with one size only: {}", top.join(", "));
    }
    for (what, c) in &input.notes {
        println!("note: {what}: {c}");
    }
    for m in Model::ALL {
        print!("{}", fit_errors(n, m));
        print!("{}", render(&input, judge, m)?);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use sc_size::network::{Cell, Net, Pin, Source, Wire};

    #[test]
    fn the_reader_gets_the_dont_use_of_the_run_and_nothing_else() {
        let sets = "--set\nsynth.dont_use=[\"a*\"]\n--set\nplace.x=1\n--set\nwire.signal_c_ff_per_um=0.2\n";
        assert_eq!(
            reader_sets(sets, vec!["k=v".to_owned()]),
            vec!["k=v".to_owned(), "synth.dont_use=[\"a*\"]".to_owned()]
        );
    }

    #[test]
    fn a_wire_stage_error_is_the_model_minus_the_arrival_difference_of_the_timer() {
        // Port -> port through a wire with Elmore delay 22 ps to its one sink; the timer says 20
        // on the rising edge and 25 on the falling one.
        let net = Network {
            groups: vec![],
            cells: Vec::<Cell>::new(),
            pins: vec![
                Pin {
                    cell: NONE,
                    pin: 0,
                    port_load_ff: 0.0,
                },
                Pin {
                    cell: NONE,
                    pin: 0,
                    port_load_ff: 1.0,
                },
            ],
            nets: vec![Net {
                driver: 0,
                sinks: vec![1],
                wire: Wire {
                    parent: vec![0, 0],
                    r: vec![0.0, 2.0],
                    c: vec![0.0, 10.0],
                    node: vec![0, 1],
                },
            }],
            sources: Vec::<Source>::new(),
        };
        let timer = Timing {
            arrival: vec![[0.0, 0.0], [20.0, 25.0]],
            slew: vec![[10.0; 2]; 2],
        };
        // The sink node holds 10 + 1 fF: Elmore = 2 * 11 = 22.
        let st = stage_errors(&net, &timer, Model::Env);
        assert_eq!(st.wire, vec![2.0, -3.0]);
        assert_eq!(st.cell, Vec::<f64>::new());
    }

    #[test]
    fn distributions_are_by_nearest_rank() {
        let v: Vec<f64> = (1..=100).map(f64::from).collect();
        let d = dist(&v);
        assert_eq!((d.n, d.p5, d.p95), (100, 5.0, 95.0));
        assert!((d.median - 50.5).abs() < 1e-12);
    }
}
