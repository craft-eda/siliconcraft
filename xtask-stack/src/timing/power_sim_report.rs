//! The comparison of the simulated activity with the propagated one (`--power --simulate`):
//! the classes of nets, the per-class means with their intervals, the spread of the per-net
//! error, and the bands of the limits.
//!
//! The classes are the flop classes of `power_regs` for the outputs of flops, the clock network,
//! the primary inputs, the tie cells and the combinational nets by depth band. Densities are
//! printed in toggles per cycle of the simulated clock; probabilities as they are.
//!
//! The interval of a class mean is Student's `t` over the means of the batches. The batches
//! are separate runs of consecutive cycles, so the interval holds for dependent cycles and
//! dependent nets, which a binomial interval of the counts does not.

use std::collections::{BTreeMap, HashMap};

use anyhow::{Result, bail};

use super::power_regs::{Class, Driver, NetInfo};
use super::power_sim::{Counts, Plan};
use super::stats::quantile;

/// The two-sided 95 % critical values of Student's `t` for 1 to 30 degrees of freedom (NIST/SEMATECH
/// e-Handbook of Statistical Methods, table of critical values of the `t` distribution).
const T95: [f64; 30] = [
    12.706, 4.303, 3.182, 2.776, 2.571, 2.447, 2.365, 2.306, 2.262, 2.228, 2.201, 2.179, 2.160,
    2.145, 2.131, 2.120, 2.110, 2.101, 2.093, 2.086, 2.080, 2.074, 2.069, 2.064, 2.060, 2.056,
    2.052, 2.048, 2.045, 2.042,
];

/// The density of a net with fewer than this many changes in the run is not given a relative
/// error: its simulated value has a spread of more than 10 %.
pub const FLOOR_COUNT: f64 = 100.0;

/// The depth bands of the combinational nets: the first level and the last level of each.
const BANDS: [(u32, u32); 5] = [(1, 1), (2, 3), (4, 7), (8, 15), (16, u32::MAX)];

/// The activity of one net by the simulation, per cycle: the density and the probability, for
/// the run and for each batch.
#[derive(Debug, Clone)]
pub struct NetSim {
    pub d: f64,
    pub p: f64,
    pub d_batch: Vec<f64>,
    pub p_batch: Vec<f64>,
}

/// The nets of the netlist with their simulated activity.
#[derive(Debug)]
pub struct Sim {
    pub plan: Plan,
    /// The clock period in ns.
    pub period: f64,
    /// By net index: the simulated activity (every net of the top module has one).
    pub nets: Vec<NetSim>,
}

impl Sim {
    /// The activity of each net from the counts: `data` and `clocks` are the net indices in the
    /// order of the counts.
    ///
    /// # Errors
    /// A net that no count names.
    pub fn new(
        plan: Plan,
        period: f64,
        n_nets: usize,
        data: &[usize],
        clocks: &[usize],
        counts: &Counts,
    ) -> Result<Sim> {
        let len = f64::from(plan.batch_cycles);
        let mut nets: Vec<Option<NetSim>> = vec![None; n_nets];
        for (k, &net) in data.iter().enumerate() {
            let d_batch: Vec<f64> = counts
                .batches
                .iter()
                .map(|b| f64::from(b.changes[k]) / len)
                .collect();
            let p_batch: Vec<f64> = counts
                .batches
                .iter()
                .map(|b| f64::from(b.ones[k]) / len)
                .collect();
            nets[net] = Some(NetSim {
                d: mean(&d_batch),
                p: mean(&p_batch),
                d_batch,
                p_batch,
            });
        }
        for (k, &net) in clocks.iter().enumerate() {
            let d_batch: Vec<f64> = counts
                .batches
                .iter()
                .map(|b| 2.0 * f64::from(b.pulses[k]) / len)
                .collect();
            let p_batch: Vec<f64> = d_batch.iter().map(|d| d / 4.0).collect();
            nets[net] = Some(NetSim {
                d: mean(&d_batch),
                p: mean(&p_batch),
                d_batch,
                p_batch,
            });
        }
        let nets: Option<Vec<NetSim>> = nets.into_iter().collect();
        let Some(nets) = nets else {
            bail!("a net of the netlist is in no count of the simulation");
        };
        Ok(Sim { plan, period, nets })
    }

    /// The activity of every net as `power.report` takes it: name, density per ns, probability.
    #[must_use]
    pub fn activity(&self, nets: &[NetInfo]) -> Vec<(String, f64, f64)> {
        nets.iter()
            .zip(&self.nets)
            .map(|(n, s)| (n.name.clone(), s.d / self.period, s.p))
            .collect()
    }
}

/// The mean of a slice (0 for none).
#[must_use]
pub fn mean(v: &[f64]) -> f64 {
    #[allow(clippy::cast_precision_loss, reason = "a count of nets")]
    let n = v.len().max(1) as f64;
    v.iter().sum::<f64>() / n
}

/// The half width of the 95 % interval of the mean of `batch_means` (Student's `t`).
///
/// # Errors
/// Fewer than 2 or more than 31 batches.
pub fn half_width(batch_means: &[f64]) -> Result<f64> {
    let n = batch_means.len();
    if !(2..=31).contains(&n) {
        bail!("{n} batches: the interval is tabulated for 2 to 31");
    }
    let m = mean(batch_means);
    #[allow(clippy::cast_precision_loss, reason = "a count of batches")]
    let (nf, var) = (
        n as f64,
        batch_means.iter().map(|x| (x - m) * (x - m)).sum::<f64>() / (n as f64 - 1.0),
    );
    Ok(T95[n - 2] * (var / nf).sqrt())
}

/// The class of a net: the index into [`class_names`].
#[must_use]
pub fn class_of(net: &NetInfo, reg: &HashMap<&str, Class>, input: bool) -> usize {
    if net.clock {
        return 0;
    }
    match net.driver {
        Driver::Flop => match reg.get(net.name.as_str()) {
            Some(Class::RegisterFile) => 1,
            Some(Class::Enable) => 2,
            Some(Class::Plain) => 3,
            Some(Class::Inverted) => 4,
            _ => 5,
        },
        Driver::Other => 6,
        Driver::None => {
            if input {
                7
            } else {
                8
            }
        }
        Driver::Tie => 9,
        Driver::Comb => {
            let b = BANDS
                .iter()
                .position(|&(lo, hi)| net.depth >= lo && net.depth <= hi)
                .unwrap_or(BANDS.len() - 1);
            10 + b
        }
    }
}

/// The names of the classes, in table order.
#[must_use]
pub fn class_names() -> Vec<String> {
    let mut v: Vec<String> = [
        "clock network",
        Class::RegisterFile.name(),
        Class::Enable.name(),
        Class::Plain.name(),
        Class::Inverted.name(),
        "other flops",
        "latch outputs",
        "primary inputs",
        "undriven nets",
        "tie cells",
    ]
    .iter()
    .map(|s| (*s).to_owned())
    .collect();
    for (lo, hi) in BANDS {
        v.push(if lo == hi {
            format!("combinational depth {lo}")
        } else if hi == u32::MAX {
            format!("combinational depth {lo}+")
        } else {
            format!("combinational depth {lo}-{hi}")
        });
    }
    v
}

/// One quantity of one tool for one class, over its nets.
#[derive(Debug, Default, Clone)]
struct Spread {
    abs: Vec<f64>,
    rel: Vec<f64>,
}

fn q3(v: &[f64]) -> String {
    if v.is_empty() {
        return format!("{:>8} {:>8} {:>8}", "-", "-", "-");
    }
    let q = |x: f64| quantile(v, x).unwrap_or(f64::NAN);
    format!("{:8.5} {:8.5} {:8.5}", q(0.5), q(0.9), q(0.99))
}

/// What the comparison measured, by name, for the bands of the limits.
pub type Measured = BTreeMap<String, f64>;

/// One side (a tool) of a comparison of one quantity: the per-net values per cycle (density) or
/// plain (probability), `None` for a net the tool prints nothing for.
pub struct Side<'a> {
    pub name: &'a str,
    pub density: &'a [Option<f64>],
    pub prob: &'a [Option<f64>],
}

/// Prints the per-class tables and returns the measured values and the relative half width of
/// the interval of each class mean. `ours` is the first side, and
/// the quantities of the limits are measured on it.
///
/// # Errors
/// An interval that cannot be computed.
#[allow(
    clippy::too_many_lines,
    reason = "one report: means, spread and the measured values of each class"
)]
pub fn report(
    sim: &Sim,
    class: &[usize],
    sides: &[Side<'_>],
    total_cycles: u32,
) -> Result<(Measured, Vec<(String, f64)>)> {
    let names = class_names();
    let floor = FLOOR_COUNT / f64::from(total_cycles);
    let mut measured = Measured::new();
    let mut cis: Vec<(String, f64)> = Vec::new();
    println!(
        "  activity by class, simulated against propagated (density in toggles per cycle of the \
         {:.1} ns clock, probability of 1; the interval is the 95 % interval of the class mean \
         over {} batches of {} cycles):",
        sim.period, sim.plan.batches, sim.plan.batch_cycles
    );
    for (what, density) in [("density", true), ("probability", false)] {
        println!("  {what}:");
        print!("    {:<24} {:>6}  {:>21}", "class", "nets", "simulation");
        for s in sides {
            print!("  {:>9}", s.name);
        }
        println!("  {:>9}", "interval/mean");
        for (c, name) in names.iter().enumerate() {
            let idx: Vec<usize> = (0..class.len()).filter(|&i| class[i] == c).collect();
            if idx.is_empty() {
                continue;
            }
            let pick = |i: usize| {
                let s = &sim.nets[i];
                if density { s.d } else { s.p }
            };
            let sim_mean = mean(&idx.iter().map(|&i| pick(i)).collect::<Vec<_>>());
            let batch_means: Vec<f64> = (0..sim.plan.batches as usize)
                .map(|b| {
                    mean(
                        &idx.iter()
                            .map(|&i| {
                                let s = &sim.nets[i];
                                if density { s.d_batch[b] } else { s.p_batch[b] }
                            })
                            .collect::<Vec<_>>(),
                    )
                })
                .collect();
            let hw = half_width(&batch_means)?;
            print!(
                "    {name:<24} {:>6}  {sim_mean:9.5} +- {hw:8.5}",
                idx.len()
            );
            for (si, s) in sides.iter().enumerate() {
                let vals: Vec<f64> = idx
                    .iter()
                    .filter_map(|&i| if density { s.density[i] } else { s.prob[i] })
                    .collect();
                if vals.is_empty() {
                    print!("  {:>9}", "-");
                } else {
                    print!("  {:9.5}", mean(&vals));
                }
                if si == 0 && sim_mean > 0.0 && !vals.is_empty() {
                    measured.insert(
                        format!("{name}/rel_{}", if density { "density" } else { "prob" }),
                        mean(&vals) / sim_mean - 1.0,
                    );
                }
            }
            if sim_mean > 0.0 {
                println!("  {:9.4}", hw / sim_mean);
                cis.push((
                    format!("{name} {}", if density { "density" } else { "probability" }),
                    hw / sim_mean,
                ));
            } else {
                println!("  {:>9}", "-");
            }
        }
    }
    println!(
        "  per-net error against the simulation (median, p90, p99 of |tool - simulation|; \
         relative error over the nets with at least {FLOOR_COUNT} simulated changes or cycles at \
         1, that is a value of at least {floor:.5}):"
    );
    for (what, density) in [("density", true), ("probability", false)] {
        println!("  {what}:");
        for (c, name) in names.iter().enumerate() {
            let idx: Vec<usize> = (0..class.len()).filter(|&i| class[i] == c).collect();
            if idx.is_empty() {
                continue;
            }
            for (si, s) in sides.iter().enumerate() {
                let mut sp = Spread::default();
                for &i in &idx {
                    let sv = if density {
                        sim.nets[i].d
                    } else {
                        sim.nets[i].p
                    };
                    let Some(v) = (if density { s.density[i] } else { s.prob[i] }) else {
                        continue;
                    };
                    sp.abs.push((v - sv).abs());
                    if sv >= floor {
                        sp.rel.push((v - sv).abs() / sv);
                    }
                }
                println!(
                    "    {name:<24} {:<9} abs {}   rel {} ({} nets)",
                    s.name,
                    q3(&sp.abs),
                    q3(&sp.rel),
                    sp.rel.len()
                );
                if si == 0 && !sp.rel.is_empty() {
                    let key = if density { "density" } else { "prob" };
                    for (tag, q) in [("p50", 0.5), ("p90", 0.9)] {
                        measured.insert(
                            format!("{name}/err_{key}_{tag}"),
                            quantile(&sp.rel, q).unwrap_or(f64::NAN),
                        );
                    }
                }
            }
        }
    }
    Ok((measured, cis))
}

/// The floor of a quantity of the limits by its name: the difference allowed at 0.
#[must_use]
pub fn band_floor(key: &str) -> f64 {
    if key.starts_with("power/") {
        0.01
    } else {
        0.02
    }
}

/// The values of `measured` outside their band in `limits` (`|v - m| <= max(0.25 |m|, floor)`),
/// a measured value without a limit and a limit that was not measured.
#[must_use]
pub fn check_bands(measured: &Measured, limits: &BTreeMap<String, f64>) -> Vec<String> {
    let mut bad = Vec::new();
    for (k, v) in measured {
        let Some(m) = limits.get(k) else {
            bad.push(format!("{k}: measured {v:+.5} has no limit"));
            continue;
        };
        let tol = (0.25 * m.abs()).max(band_floor(k));
        if v.is_nan() || (v - m).abs() > tol {
            bad.push(format!(
                "{k}: {v:+.5} is outside {m:+.5} +- {tol:.5} on the {} side",
                if *v < *m { "low" } else { "high" }
            ));
        }
    }
    for k in limits.keys() {
        if !measured.contains_key(k) {
            bad.push(format!("{k}: a limit that the run did not measure"));
        }
    }
    bad
}

/// Prints the class means of the first and of the last batch, for the classes of registers: a
/// mean that drifts means the warm-up was too short for the state to forget its power-up value.
pub fn stationarity(sim: &Sim, class: &[usize]) {
    let names = class_names();
    println!(
        "  stationarity: class mean of the first and of the last batch (density, probability):"
    );
    for (c, name) in names.iter().enumerate().take(5).skip(1) {
        let idx: Vec<usize> = (0..class.len()).filter(|&i| class[i] == c).collect();
        if idx.is_empty() {
            continue;
        }
        let at = |b: usize, density: bool| {
            mean(
                &idx.iter()
                    .map(|&i| {
                        let s = &sim.nets[i];
                        if density { s.d_batch[b] } else { s.p_batch[b] }
                    })
                    .collect::<Vec<_>>(),
            )
        };
        let last = sim.plan.batches as usize - 1;
        println!(
            "    {:<24} density {:8.5} {:8.5}   probability {:7.4} {:7.4}",
            name,
            at(0, true),
            at(last, true),
            at(0, false),
            at(last, false)
        );
    }
}

/// The combinational nets of depth 1 (every input is a port, a flop or a latch output) by the
/// sum of the simulated densities of their inputs. For each net the propagation formula is
/// evaluated on the **simulated** probabilities and densities of its inputs, so that what is
/// left against the simulated density of the net is the formula alone (the transitions of
/// several inputs of one cycle merged into one change, and inputs that are not independent),
/// not the error of the inputs. Printed: the nets, the mean sum, the mean simulated density,
/// the mean of the formula on the simulated inputs, the mean propagated density of `sc`, and
/// the ratios of the last two to the first. The probability is the same: the formula on the
/// simulated input probabilities against the simulated probability.
#[allow(
    clippy::too_many_lines,
    reason = "two tables of one comparison, one loop over the nets each"
)]
pub fn simultaneity(sim: &Sim, nets: &[NetInfo], ours: &[Option<f64>]) {
    const EDGES: [f64; 5] = [0.02, 0.05, 0.1, 0.2, f64::INFINITY];
    println!(
        "  depth 1 combinational nets by the sum of the simulated densities of their inputs \
         (per cycle; the formula is the one of sc on the simulated activity of the inputs):"
    );
    println!(
        "    {:<16} {:>6} {:>8} {:>10} {:>10} {:>10} {:>9} {:>9}",
        "sum of inputs", "nets", "sum", "simulated", "formula", "sc", "formula/s", "sc/s"
    );
    let mut lo = 0.0;
    let mut prob_gap: Vec<f64> = Vec::new();
    for hi in EDGES {
        let mut rows: Vec<(f64, f64, f64, f64)> = Vec::new();
        for (i, n) in nets.iter().enumerate() {
            let Some((f, ins)) = &n.function else {
                continue;
            };
            if n.driver != Driver::Comb || n.depth != 1 || n.clock {
                continue;
            }
            let p: Vec<f64> = ins
                .iter()
                .map(|x| x.map_or(0.5, |k| sim.nets[k].p))
                .collect();
            let d: Vec<f64> = ins
                .iter()
                .map(|x| x.map_or(0.0, |k| sim.nets[k].d))
                .collect();
            let sum: f64 = d.iter().sum();
            if !(sum >= lo && sum < hi) {
                continue;
            }
            let (Some(formula), Some(o), Some(pf)) = (
                sc_power::transition_density(f, &p, &d),
                ours[i],
                sc_power::signal_prob(f, &p),
            ) else {
                continue;
            };
            prob_gap.push((pf - sim.nets[i].p).abs());
            rows.push((sum, sim.nets[i].d, formula, o));
        }
        if !rows.is_empty() {
            let m =
                |f: fn(&(f64, f64, f64, f64)) -> f64| mean(&rows.iter().map(f).collect::<Vec<_>>());
            let (s, d, fo, o) = (m(|r| r.0), m(|r| r.1), m(|r| r.2), m(|r| r.3));
            println!(
                "    {:<16} {:>6} {s:8.4} {d:10.5} {fo:10.5} {o:10.5} {:9.3} {:9.3}",
                format!(
                    "{lo:.2} to {}",
                    if hi.is_finite() {
                        format!("{hi:.2}")
                    } else {
                        "up".to_owned()
                    }
                ),
                rows.len(),
                fo / d,
                o / d
            );
        }
        lo = hi;
    }
    println!(
        "    probability: mean |formula on the simulated input probabilities - simulated \
         probability| = {:.5} over {} nets",
        mean(&prob_gap),
        prob_gap.len()
    );
    // The same for every combinational net, by depth band: one step of the formula on the
    // simulated inputs against the simulated net, and the propagated value of sc.
    println!(
        "  combinational nets by depth, the formula on the simulated inputs of each net (per \
         cycle):"
    );
    println!(
        "    {:<16} {:>6} {:>10} {:>10} {:>10} {:>9} {:>9}",
        "depth", "nets", "simulated", "formula", "sc", "formula/s", "sc/s"
    );
    let names = class_names();
    for (b, (lo, hi)) in BANDS.iter().enumerate() {
        let mut rows: Vec<(f64, f64, f64)> = Vec::new();
        for (i, n) in nets.iter().enumerate() {
            let Some((f, ins)) = &n.function else {
                continue;
            };
            if n.driver != Driver::Comb || n.clock || n.depth < *lo || n.depth > *hi {
                continue;
            }
            let p: Vec<f64> = ins
                .iter()
                .map(|x| x.map_or(0.5, |k| sim.nets[k].p))
                .collect();
            let d: Vec<f64> = ins
                .iter()
                .map(|x| x.map_or(0.0, |k| sim.nets[k].d))
                .collect();
            if let (Some(fo), Some(o)) = (sc_power::transition_density(f, &p, &d), ours[i]) {
                rows.push((sim.nets[i].d, fo, o));
            }
        }
        if rows.is_empty() {
            continue;
        }
        let m = |f: fn(&(f64, f64, f64)) -> f64| mean(&rows.iter().map(f).collect::<Vec<_>>());
        let (s, fo, o) = (m(|r| r.0), m(|r| r.1), m(|r| r.2));
        println!(
            "    {:<16} {:>6} {s:10.5} {fo:10.5} {o:10.5} {:9.3} {:9.3}",
            names[10 + b].trim_start_matches("combinational depth "),
            rows.len(),
            fo / s,
            o / s
        );
    }
}

/// For each class of flops, the register rule of `sc` evaluated on the **simulated** probabilities
/// and densities of the leaves of the next-state function, against the simulated register
/// output and the propagated value of `sc` (mean per flop, in toggles per cycle and
/// probability). What is left between the rule and the simulation is the rule (independent
/// captures and independent leaves); what is left between the propagated value and the rule is
/// the error of the leaves that `sc` propagated.
#[allow(
    clippy::many_single_char_names,
    reason = "p, d, r and s are the probability, density, rule and simulation of one flop"
)]
pub fn register_rule(
    sim: &Sim,
    nets: &[NetInfo],
    flops: &[super::power_regs::Flop],
    ours_d: &[Option<f64>],
    ours_p: &[Option<f64>],
) {
    use super::power_regs::ours_rule;
    let index: HashMap<&str, usize> = nets
        .iter()
        .enumerate()
        .map(|(i, n)| (n.name.as_str(), i))
        .collect();
    println!(
        "  register rule of sc on the simulated leaves (mean per flop; density per cycle, \
         probability; flops; simulated output, rule on simulated leaves, propagated by sc):"
    );
    for class in [Class::RegisterFile, Class::Enable, Class::Plain] {
        let (mut n, mut acc) = (0_u32, [0.0_f64; 6]);
        let (mut err_r, mut err_o) = (0.0, 0.0);
        for f in flops.iter().filter(|f| f.class == class) {
            let (Some(cone), Some(q)) = (&f.cone, f.q.as_deref()) else {
                continue;
            };
            let Some(&qi) = index.get(q) else { continue };
            let leaves: Option<Vec<usize>> = cone
                .leaves
                .iter()
                .map(|l| index.get(l.as_str()).copied())
                .collect();
            let (Some(leaves), Some(od), Some(op)) = (leaves, ours_d[qi], ours_p[qi]) else {
                continue;
            };
            // The clock of the flop as simulated: a gated clock pulses only in some cycles.
            let Some(&ci) = f.clock.as_deref().and_then(|c| index.get(c)) else {
                continue;
            };
            let p: Vec<f64> = leaves.iter().map(|&i| sim.nets[i].p).collect();
            let d: Vec<f64> = leaves.iter().map(|&i| sim.nets[i].d / sim.period).collect();
            let Some(r) = ours_rule(cone, &p, &d, sim.nets[ci].d / sim.period) else {
                continue;
            };
            let s = &sim.nets[qi];
            let rd = r.density * sim.period;
            acc[0] += s.d;
            acc[1] += s.p;
            acc[2] += rd;
            acc[3] += r.prob;
            acc[4] += od;
            acc[5] += op;
            err_r += (r.prob - s.p).abs();
            err_o += (op - s.p).abs();
            n += 1;
        }
        if n > 0 {
            let k = f64::from(n);
            println!(
                "    {:<24} {n:>5} flops  density {:8.5} {:8.5} {:8.5}   probability {:7.4} \
                 {:7.4} {:7.4}   mean |p - simulated|: rule {:6.4}, propagated {:6.4}",
                class.name(),
                acc[0] / k,
                acc[2] / k,
                acc[4] / k,
                acc[1] / k,
                acc[3] / k,
                acc[5] / k,
                err_r / k,
                err_o / k
            );
        }
    }
}

/// For each class of flops: how fast the leaves of the next-state function change in the
/// simulation (the mean over leaves of the density) against the rate at which independent
/// draws of the same leaves would change, `2 p (1 - p)`. The register rule draws the leaves
/// afresh at each capture, so a ratio far below 1 is a leaf that keeps its value from capture
/// to capture.
pub fn leaf_rates(
    sim: &Sim,
    nets: &[NetInfo],
    flops: &[super::power_regs::Flop],
    ours_p: &[Option<f64>],
) {
    let index: HashMap<&str, usize> = nets
        .iter()
        .enumerate()
        .map(|(i, n)| (n.name.as_str(), i))
        .collect();
    println!(
        "  leaves of the next-state function of the flops, by class (per cycle; flops, mean \
         simulated leaf density, mean 2 p (1 - p) of the leaf with the simulated p and with \
         that of sc; mean leaf probability simulated and of sc):"
    );
    for class in [Class::RegisterFile, Class::Enable, Class::Plain] {
        let (mut n, mut d, mut r, mut r_sc, mut p_sim, mut p_sc) = (0_u32, 0.0, 0.0, 0.0, 0.0, 0.0);
        for f in flops.iter().filter(|f| f.class == class) {
            let Some(cone) = &f.cone else { continue };
            let leaves: Vec<usize> = cone
                .leaves
                .iter()
                .filter_map(|l| index.get(l.as_str()).copied())
                .collect();
            if leaves.is_empty() {
                continue;
            }
            #[allow(clippy::cast_precision_loss, reason = "a count of leaves")]
            let k = leaves.len() as f64;
            d += leaves.iter().map(|&i| sim.nets[i].d).sum::<f64>() / k;
            r += leaves
                .iter()
                .map(|&i| 2.0 * sim.nets[i].p * (1.0 - sim.nets[i].p))
                .sum::<f64>()
                / k;
            let sc: Vec<f64> = leaves.iter().filter_map(|&i| ours_p[i]).collect();
            if sc.len() == leaves.len() {
                r_sc += sc.iter().map(|p| 2.0 * p * (1.0 - p)).sum::<f64>() / k;
                p_sc += sc.iter().sum::<f64>() / k;
            }
            p_sim += leaves.iter().map(|&i| sim.nets[i].p).sum::<f64>() / k;
            n += 1;
        }
        if n > 0 {
            let n = f64::from(n);
            println!(
                "    {:<24} {n:>5.0} flops, {:8.5}, {:8.5}, {:8.5}; {:7.4}, {:7.4}",
                class.name(),
                d / n,
                r / n,
                r_sc / n,
                p_sim / n,
                p_sc / n
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::power_sim::Batch;
    use super::*;

    fn net(name: &str, driver: Driver, depth: u32, clock: bool) -> NetInfo {
        NetInfo {
            name: name.to_owned(),
            base: name.to_owned(),
            bit: None,
            driver,
            clock,
            reads: Vec::new(),
            function: None,
            depth,
        }
    }

    #[test]
    fn the_interval_is_students_t_over_the_batch_means() {
        // Mean 2, variance 1, standard error sqrt(1/3), t(0.975; 2) = 4.303.
        let hw = half_width(&[1.0, 2.0, 3.0]).unwrap();
        assert!((hw - 4.303 * (1.0_f64 / 3.0).sqrt()).abs() < 1e-12, "{hw}");
        assert_eq!(half_width(&[5.0, 5.0]).unwrap(), 0.0);
        let e = half_width(&[1.0]).unwrap_err();
        assert!(
            e.to_string()
                .contains("1 batches: the interval is tabulated for 2 to 31"),
            "{e}"
        );
    }

    #[test]
    fn a_net_is_in_the_class_of_its_driver_and_its_depth() {
        let reg: HashMap<&str, Class> = [("q", Class::RegisterFile), ("qn", Class::Inverted)]
            .into_iter()
            .collect();
        let at = |n: NetInfo, input: bool| class_of(&n, &reg, input);
        assert_eq!(at(net("clk", Driver::None, 0, true), true), 0);
        assert_eq!(at(net("q", Driver::Flop, 0, false), false), 1);
        assert_eq!(at(net("qn", Driver::Flop, 0, false), false), 4);
        assert_eq!(at(net("other", Driver::Flop, 0, false), false), 5);
        assert_eq!(at(net("l", Driver::Other, 0, false), false), 6);
        assert_eq!(at(net("a", Driver::None, 0, false), true), 7);
        assert_eq!(at(net("open", Driver::None, 0, false), false), 8);
        assert_eq!(at(net("t", Driver::Tie, 0, false), false), 9);
        for (depth, class) in [
            (1, 10),
            (2, 11),
            (3, 11),
            (4, 12),
            (7, 12),
            (8, 13),
            (15, 13),
            (16, 14),
            (90, 14),
        ] {
            assert_eq!(
                at(net("c", Driver::Comb, depth, false), false),
                class,
                "depth {depth}"
            );
        }
        assert_eq!(class_names().len(), 15);
    }

    #[test]
    fn the_counts_become_densities_and_probabilities_per_cycle() {
        let plan = Plan {
            seed: 1,
            q: 0.1,
            warmup: 1,
            batches: 2,
            batch_cycles: 10,
            reset: 0,
        };
        let counts = Counts {
            batches: vec![
                Batch {
                    changes: vec![2],
                    ones: vec![5],
                    pulses: vec![10],
                },
                Batch {
                    changes: vec![4],
                    ones: vec![7],
                    pulses: vec![10],
                },
            ],
            unknown: (0, Vec::new()),
        };
        let sim = Sim::new(plan, 13.0, 2, &[0], &[1], &counts).unwrap();
        assert!((sim.nets[0].d - 0.3).abs() < 1e-12 && (sim.nets[0].p - 0.6).abs() < 1e-12);
        // A clock net with one pulse per cycle: two toggles per cycle, a probability of one half.
        assert_eq!((sim.nets[1].d, sim.nets[1].p), (2.0, 0.5));
        let nets = [
            net("a", Driver::None, 0, false),
            net("clk", Driver::None, 0, true),
        ];
        let act = sim.activity(&nets);
        assert!((act[0].1 - 0.3 / 13.0).abs() < 1e-12, "{act:?}");
        assert!((act[1].1 - 2.0 / 13.0).abs() < 1e-12, "{act:?}");
        let e = Sim::new(plan, 13.0, 3, &[0], &[1], &counts).unwrap_err();
        assert!(
            e.to_string()
                .contains("a net of the netlist is in no count"),
            "{e}"
        );
    }

    #[test]
    fn a_band_fails_on_both_sides_and_on_a_missing_entry() {
        let limits: BTreeMap<String, f64> = [
            ("a/rel_density", 1.0),
            ("b/rel_density", 0.0),
            ("gone/rel_density", 1.0),
        ]
        .iter()
        .map(|(k, v)| ((*k).to_owned(), *v))
        .collect();
        let m = |a: f64, b: f64| -> Measured {
            [("a/rel_density", a), ("b/rel_density", b)]
                .iter()
                .map(|(k, v)| ((*k).to_owned(), *v))
                .collect()
        };
        // Inside: 25 % of 1.0 around 1.0 and the floor 0.02 around 0.
        let bad = check_bands(&m(1.2, 0.015), &limits);
        assert_eq!(
            bad,
            ["gone/rel_density: a limit that the run did not measure"]
        );
        let bad = check_bands(&m(1.3, 0.015), &limits);
        assert!(
            bad.iter().any(|b| b.starts_with(
                "a/rel_density: +1.30000 is outside +1.00000 +- 0.25000 on the high side"
            )),
            "{bad:?}"
        );
        let bad = check_bands(&m(0.7, 0.03), &limits);
        assert!(
            bad.iter()
                .any(|b| b.contains("a/rel_density") && b.ends_with("on the low side")),
            "{bad:?}"
        );
        assert!(
            bad.iter()
                .any(|b| b.contains("b/rel_density") && b.ends_with("on the high side")),
            "{bad:?}"
        );
        let mut extra = m(1.0, 0.0);
        extra.insert("new/rel_density".to_owned(), 0.1);
        let bad = check_bands(&extra, &limits);
        assert!(
            bad.iter()
                .any(|b| b == "new/rel_density: measured +0.10000 has no limit"),
            "{bad:?}"
        );
    }
}
