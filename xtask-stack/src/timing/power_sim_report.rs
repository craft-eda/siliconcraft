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
use std::fmt::Write as _;
use std::path::Path;

use anyhow::{Context, Result, bail};

use super::power_regs::{Class, Driver, Flop, NetInfo, OursRule, ours_rule};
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
    /// Per net: whether the tool must print a value for it. A net that no cell drives (a port)
    /// has none in the dump of the reference tool, which lists the pins of cells.
    pub expected: &'a [bool],
}

/// What [`report`] returns.
pub struct Report {
    /// The values of the limits.
    pub measured: Measured,
    /// The relative half width of the interval of each class mean, by name.
    pub cis: Vec<(String, f64)>,
    /// The nets that a tool had to print a value for and did not, as messages.
    pub unmatched: Vec<String>,
}

/// Prints the per-class tables and returns the measured values, the relative half width of
/// the interval of each class mean and the nets without a value. `ours` is the first side, and
/// the quantities of the limits are measured on it. The mean of a side is over the nets it has
/// a value for, and the simulated mean it is compared with is over the same nets.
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
    net_names: &[&str],
    total_cycles: u32,
) -> Result<Report> {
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
                // The simulated mean over the same nets as the tool's.
                let same: Vec<f64> = idx
                    .iter()
                    .filter(|&&i| if density { s.density[i] } else { s.prob[i] }.is_some())
                    .map(|&i| pick(i))
                    .collect();
                let same_mean = mean(&same);
                if si == 0 && same_mean > 0.0 && !vals.is_empty() {
                    measured.insert(
                        format!("{name}/rel_{}", if density { "density" } else { "prob" }),
                        mean(&vals) / same_mean - 1.0,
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
    let unmatched = net_matching(class, &names, sides, net_names);
    Ok(Report {
        measured,
        cis,
        unmatched,
    })
}

/// Prints how many nets each side has a value for, class by class, and returns one message per
/// class and side with a net that must have a value and has none, with the first names.
fn net_matching(
    class: &[usize],
    names: &[String],
    sides: &[Side<'_>],
    net_names: &[&str],
) -> Vec<String> {
    let mut out = Vec::new();
    println!(
        "  net matching (nets with a value of the tool against nets that must have one; a net \
         that no cell drives has no value in the dump of the reference tool and need not):"
    );
    for s in sides {
        let must: Vec<usize> = (0..class.len()).filter(|&i| s.expected[i]).collect();
        let missing: Vec<usize> = must
            .iter()
            .copied()
            .filter(|&i| s.density[i].is_none() || s.prob[i].is_none())
            .collect();
        println!(
            "    {:<8} {} of {} nets that must have a value ({} nets of the netlist)",
            s.name,
            must.len() - missing.len(),
            must.len(),
            class.len()
        );
        for (c, name) in names.iter().enumerate() {
            let m: Vec<usize> = missing.iter().copied().filter(|&i| class[i] == c).collect();
            if m.is_empty() {
                continue;
            }
            let first = m
                .iter()
                .take(5)
                .map(|&i| net_names[i])
                .collect::<Vec<_>>()
                .join(", ");
            let total = must.iter().filter(|&&i| class[i] == c).count();
            let msg = format!(
                "{} has no value for {} of {total} nets of the class `{name}`, first: {first}",
                s.name,
                m.len()
            );
            println!("      {msg}");
            out.push(msg);
        }
    }
    out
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
/// the mean of the formula on the simulated inputs, the mean propagated density of `siliconcraft`, and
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

/// The flop classes of the register tables.
const REGISTER_CLASSES: [Class; 3] = [Class::RegisterFile, Class::Enable, Class::Plain];

/// Why the register rule is not evaluated on a flop.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Skips {
    /// The flop has no next-state function over leaves.
    pub no_cone: Vec<String>,
    /// The flop has no output net.
    pub no_output: Vec<String>,
    /// The output, a leaf or the clock of the flop is no net of the netlist, or `siliconcraft` has no
    /// value for the output or a leaf.
    pub net_missing: Vec<String>,
    /// The rule is undefined: `a + b = 0`, a state that no leaf value changes.
    pub undefined: Vec<String>,
}

/// One flop whose rule was evaluated on the simulated leaves.
#[derive(Debug, Clone)]
pub struct Evaluated {
    pub name: String,
    /// The index of the output net.
    pub q: usize,
    /// The indices of the leaf nets.
    pub leaves: Vec<usize>,
    /// The rule on the simulated leaves, in toggles per ns.
    pub rule: OursRule,
}

impl Evaluated {
    /// Whether the change rule is below the closed form for leaves drawn afresh at each capture.
    #[must_use]
    pub fn bound_active(&self) -> bool {
        self.rule.change < self.rule.closed
    }
}

/// The flops of `class` on which the rule of `siliconcraft` can be evaluated with the simulated
/// probabilities and densities of the leaves and the simulated clock of the flop (a gated clock
/// pulses only in some cycles), and why it cannot be on the others.
#[must_use]
pub fn evaluate_class(
    sim: &Sim,
    nets: &[NetInfo],
    flops: &[Flop],
    class: Class,
    ours_d: &[Option<f64>],
    ours_p: &[Option<f64>],
) -> (Vec<Evaluated>, Skips) {
    let index: HashMap<&str, usize> = nets
        .iter()
        .enumerate()
        .map(|(i, n)| (n.name.as_str(), i))
        .collect();
    let (mut ev, mut skips) = (Vec::new(), Skips::default());
    for f in flops.iter().filter(|f| f.class == class) {
        let Some(cone) = &f.cone else {
            skips.no_cone.push(f.name.clone());
            continue;
        };
        let Some(q) = f.q.as_deref() else {
            skips.no_output.push(f.name.clone());
            continue;
        };
        let leaves: Option<Vec<usize>> = cone
            .leaves
            .iter()
            .map(|l| index.get(l.as_str()).copied())
            .collect();
        let qi = index.get(q).copied();
        let ci = f.clock.as_deref().and_then(|c| index.get(c)).copied();
        let (Some(qi), Some(ci), Some(leaves)) = (qi, ci, leaves) else {
            skips.net_missing.push(f.name.clone());
            continue;
        };
        if ours_d[qi].is_none()
            || ours_p[qi].is_none()
            || leaves.iter().any(|&l| ours_p[l].is_none())
        {
            skips.net_missing.push(f.name.clone());
            continue;
        }
        let p: Vec<f64> = leaves.iter().map(|&i| sim.nets[i].p).collect();
        let d: Vec<f64> = leaves.iter().map(|&i| sim.nets[i].d / sim.period).collect();
        let Some(rule) = ours_rule(cone, &p, &d, sim.nets[ci].d / sim.period) else {
            skips.undefined.push(f.name.clone());
            continue;
        };
        ev.push(Evaluated {
            name: f.name.clone(),
            q: qi,
            leaves,
            rule,
        });
    }
    (ev, skips)
}

/// Whether a cell has a reset or set input: the flops of the library without one are the
/// `dfx` family (`dfxtp`, `dfxbp`, the enable and scan forms of them).
#[must_use]
pub fn has_reset(cell: &str) -> bool {
    !cell
        .strip_prefix("sky130_fd_sc_hd__")
        .unwrap_or(cell)
        .contains("dfx")
}

/// The first few names of a list, for a message.
fn first_names(v: &[String]) -> String {
    if v.is_empty() {
        return "-".to_owned();
    }
    v.iter().take(3).cloned().collect::<Vec<_>>().join(", ")
}

/// For each class of flops, the register rule of `siliconcraft` evaluated on the **simulated**
/// probabilities and densities of the leaves of the next-state function, against the simulated
/// register output and the propagated value of `siliconcraft` (mean per flop, in toggles per cycle and
/// probability).
///
/// The rule of `siliconcraft` is the change probability with the state of the previous capture
/// ([`OursRule`]); the closed form for leaves drawn afresh at each capture is printed beside it.
/// The table says, per class, in how many flops the rule is below the closed form, and the mean
/// of both. It also says why each flop that is not evaluated is left out. What is
/// left between the propagated value and the rule is the error of the leaves that `siliconcraft`
/// propagated. The per-flop values are written to `tsv` when it is given.
///
/// The leaf rates of the same flops follow: how fast their leaves change in the simulation
/// against the rate of independent draws with the same probability, `2 p (1 - p)`.
///
/// # Errors
/// The per-flop file cannot be written.
#[allow(
    clippy::many_single_char_names,
    clippy::too_many_lines,
    reason = "p, d, r and s are the probability, density, rule and simulation of one flop; two tables of one set of flops"
)]
pub fn register_rule(
    sim: &Sim,
    nets: &[NetInfo],
    flops: &[Flop],
    ours_d: &[Option<f64>],
    ours_p: &[Option<f64>],
    tsv: Option<&Path>,
) -> Result<()> {
    println!(
        "  register rule of sc on the simulated leaves, by class. The rule is the change \
         probability of the cone with the state of the previous capture (the closed form for \
         leaves drawn afresh at each capture is printed beside it); mean per evaluated flop, density per cycle, probability:"
    );
    let mut file = String::from(
        "flop\tclass\tbranch\tclosed_per_cycle\tchange_per_cycle\tsimulated_per_cycle\t\
         propagated_per_cycle\n",
    );
    let mut leaf_lines = Vec::new();
    for class in REGISTER_CLASSES {
        let (ev, skips) = evaluate_class(sim, nets, flops, class, ours_d, ours_p);
        let total = flops.iter().filter(|f| f.class == class).count();
        if total == 0 {
            continue;
        }
        println!(
            "    {}: {} of {total} flops evaluated; left out: no cone {} ({}), no output net {} \
             ({}), a net without a value {} ({}), rule undefined (no leaf value changes the \
             state) {} ({})",
            class.name(),
            ev.len(),
            skips.no_cone.len(),
            first_names(&skips.no_cone),
            skips.no_output.len(),
            first_names(&skips.no_output),
            skips.net_missing.len(),
            first_names(&skips.net_missing),
            skips.undefined.len(),
            first_names(&skips.undefined),
        );
        if ev.is_empty() {
            continue;
        }
        let per = |x: f64| x * sim.period;
        let k = |v: usize| {
            #[allow(clippy::cast_precision_loss, reason = "a count of flops")]
            let f = v.max(1) as f64;
            f
        };
        let mean_of = |sel: &dyn Fn(&Evaluated) -> f64, set: &[&Evaluated]| {
            set.iter().map(|e| sel(e)).sum::<f64>() / k(set.len())
        };
        let all: Vec<&Evaluated> = ev.iter().collect();
        let bound: Vec<&Evaluated> = ev.iter().filter(|e| e.bound_active()).collect();
        let closed: Vec<&Evaluated> = ev.iter().filter(|e| !e.bound_active()).collect();
        let sim_d = |e: &Evaluated| sim.nets[e.q].d;
        let sim_p = |e: &Evaluated| sim.nets[e.q].p;
        let ours_dens = |e: &Evaluated| ours_d[e.q].unwrap_or(f64::NAN);
        let ours_prob = |e: &Evaluated| ours_p[e.q].unwrap_or(f64::NAN);
        println!(
            "      active term: the change rule in {} flops, the closed form in {} flops",
            bound.len(),
            closed.len()
        );
        println!(
            "      density: simulated {:8.5}, closed form {:8.5}, change rule {:8.5}, rule \
             {:8.5}, propagated by sc {:8.5}",
            mean_of(&sim_d, &all),
            mean_of(&|e| per(e.rule.closed), &all),
            mean_of(&|e| per(e.rule.change), &all),
            mean_of(&|e| per(e.rule.density), &all),
            mean_of(&ours_dens, &all)
        );
        for (what, set) in [
            (
                "flops where the change rule is below the closed form",
                &bound,
            ),
            ("flops where the closed form is the smaller term", &closed),
        ] {
            if set.is_empty() {
                continue;
            }
            println!(
                "        {what} ({}): simulated {:8.5}, closed form {:8.5}, change rule {:8.5}, \
                 propagated by sc {:8.5}",
                set.len(),
                mean_of(&sim_d, set),
                mean_of(&|e| per(e.rule.closed), set),
                mean_of(&|e| per(e.rule.change), set),
                mean_of(&ours_dens, set)
            );
        }
        let err_r: f64 = ev.iter().map(|e| (e.rule.prob - sim_p(e)).abs()).sum();
        let err_o: f64 = ev.iter().map(|e| (ours_prob(e) - sim_p(e)).abs()).sum();
        println!(
            "      probability: simulated {:7.4}, rule {:7.4}, propagated by sc {:7.4}; mean \
             |p - simulated|: rule {:6.4}, propagated {:6.4}",
            mean_of(&sim_p, &all),
            mean_of(&|e| e.rule.prob, &all),
            mean_of(&ours_prob, &all),
            err_r / k(ev.len()),
            err_o / k(ev.len())
        );
        for e in &ev {
            let _ = writeln!(
                file,
                "{}\t{}\t{}\t{:.8}\t{:.8}\t{:.8}\t{:.8}",
                e.name,
                class.name(),
                if e.bound_active() { "change" } else { "closed" },
                per(e.rule.closed),
                per(e.rule.change),
                sim.nets[e.q].d,
                ours_d[e.q].map_or(f64::NAN, |v| v * sim.period)
            );
        }
        // The leaves of the same flops.
        let (mut d, mut r, mut r_sc, mut p_sim, mut p_sc) = (0.0, 0.0, 0.0, 0.0, 0.0);
        for e in &ev {
            #[allow(clippy::cast_precision_loss, reason = "a count of leaves")]
            let n = e.leaves.len().max(1) as f64;
            d += e.leaves.iter().map(|&i| sim.nets[i].d).sum::<f64>() / n;
            r += e
                .leaves
                .iter()
                .map(|&i| 2.0 * sim.nets[i].p * (1.0 - sim.nets[i].p))
                .sum::<f64>()
                / n;
            let sc: Vec<f64> = e.leaves.iter().filter_map(|&i| ours_p[i]).collect();
            r_sc += sc.iter().map(|p| 2.0 * p * (1.0 - p)).sum::<f64>() / n;
            p_sc += sc.iter().sum::<f64>() / n;
            p_sim += e.leaves.iter().map(|&i| sim.nets[i].p).sum::<f64>() / n;
        }
        let n = k(ev.len());
        leaf_lines.push(format!(
            "    {:<24} {:>5} flops, {:8.5}, {:8.5}, {:8.5}; {:7.4}, {:7.4}",
            class.name(),
            ev.len(),
            d / n,
            r / n,
            r_sc / n,
            p_sim / n,
            p_sc / n
        ));
    }
    println!(
        "  leaves of the next-state function of the same flops, by class (per cycle; flops, mean \
         simulated leaf density, mean 2 p (1 - p) of the leaf with the simulated p and with \
         that of sc; mean leaf probability simulated and of sc):"
    );
    for l in leaf_lines {
        println!("{l}");
    }
    if let Some(path) = tsv {
        std::fs::write(path, file).with_context(|| format!("cannot write {}", path.display()))?;
        println!("  the rule flop by flop: {}", path.display());
    }
    Ok(())
}

/// For each class of flops, the outputs that do not change in the counted cycles, split by
/// whether the flop has a reset. A flop without a reset that is never written keeps the state
/// that the models give it at time 0, so its probability is that value and not a measurement.
pub fn never_changing(sim: &Sim, nets: &[NetInfo], flops: &[Flop]) {
    let index: HashMap<&str, usize> = nets
        .iter()
        .enumerate()
        .map(|(i, n)| (n.name.as_str(), i))
        .collect();
    println!(
        "  register outputs that do not change in the counted cycles, by class (flops with an \
         output net; without a change: with a reset, without a reset (their probability is the \
         state of time 0)):"
    );
    for class in REGISTER_CLASSES {
        let (mut n, mut with, mut without) = (0_u32, 0_u32, 0_u32);
        for f in flops.iter().filter(|f| f.class == class) {
            let Some(&qi) = f.q.as_deref().and_then(|q| index.get(q)) else {
                continue;
            };
            n += 1;
            if sim.nets[qi].d_batch.iter().all(|&d| d == 0.0) {
                if has_reset(&f.cell) {
                    with += 1;
                } else {
                    without += 1;
                }
            }
        }
        if n > 0 {
            println!(
                "    {:<24} {n:>5} flops, no change: {with} with a reset, {without} without",
                class.name()
            );
        }
    }
}

/// The lag-1 correlation of the batch means of each register class, and the half width of the
/// interval with the batches taken two by two (half as many, twice as long), next to the one
/// with all batches: the interval of Student's `t` holds when a batch is long against the
/// correlation time, which a lag-1 correlation near 0 and a half width that does not grow show.
pub fn batch_independence(sim: &Sim, class: &[usize]) {
    let names = class_names();
    println!(
        "  independence of the batch means, register classes (lag-1 correlation of the batch \
         means; half width of the interval with all batches and with batches taken two by two, \
         relative to the mean):"
    );
    for (c, name) in names.iter().enumerate().take(4).skip(1) {
        let idx: Vec<usize> = (0..class.len()).filter(|&i| class[i] == c).collect();
        if idx.is_empty() {
            continue;
        }
        let line = |density: bool| -> String {
            let means: Vec<f64> = (0..sim.plan.batches as usize)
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
            let pairs: Vec<f64> = means.as_chunks::<2>().0.iter().map(|c| mean(c)).collect();
            let m = mean(&means);
            let rel = |v: &[f64]| half_width(v).map_or(f64::NAN, |h| h / m);
            format!(
                "lag-1 {:+.2}, half width {:.4} and {:.4}",
                lag1(&means),
                rel(&means),
                rel(&pairs)
            )
        };
        println!(
            "    {name:<24} density: {}; probability: {}",
            line(true),
            line(false)
        );
    }
}

/// The lag-1 autocorrelation of a series (0 when it is constant).
#[must_use]
pub fn lag1(v: &[f64]) -> f64 {
    let m = mean(v);
    let den: f64 = v.iter().map(|x| (x - m) * (x - m)).sum();
    if den == 0.0 {
        return 0.0;
    }
    let num: f64 = v.windows(2).map(|w| (w[0] - m) * (w[1] - m)).sum();
    num / den
}

#[cfg(test)]
mod tests {
    use super::super::power_regs::Cone;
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
            driver_pin: None,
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
            unknown_counted: 0,
            first: vec![false],
            last: vec![false],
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

    fn net_sim(d: f64, p: f64) -> NetSim {
        NetSim {
            d,
            p,
            d_batch: vec![d, d],
            p_batch: vec![p, p],
        }
    }

    fn flop(name: &str, leaf: &str, next: Vec<bool>) -> Flop {
        Flop {
            name: name.to_owned(),
            cell: "sky130_fd_sc_hd__dfxtp_1".to_owned(),
            class: Class::Plain,
            q: Some(format!("q_{name}")),
            clock: Some("clk".to_owned()),
            data: Some(leaf.to_owned()),
            data_pins: 1,
            cone: Some(Cone {
                leaves: vec![leaf.to_owned()],
                next,
            }),
        }
    }

    /// Which term of the rule is reported, and why a flop is left out, are what the table says.
    #[test]
    fn the_active_term_of_the_rule_and_the_reasons_to_skip_a_flop_are_reported() {
        // Period 10 ns. Leaf `slow` changes 0.1 and `fast` 0.5 times per cycle, both with
        // probability 0.3; the clock changes twice per cycle, so the capture rate is 0.1 per
        // ns. The closed form is 2 a b / (a + b) x 0.1 = 0.042 per ns for a plain flop.
        // The change rule is the density of the leaf: 0.01 (slow) and 0.05 (fast) per ns.
        let nets = vec![
            net("slow", Driver::None, 0, false),
            net("fast", Driver::None, 0, false),
            net("clk", Driver::None, 0, true),
            net("q_s", Driver::Flop, 0, false),
            net("q_f", Driver::Flop, 0, false),
            net("q_h", Driver::Flop, 0, false),
        ];
        let sim = Sim {
            plan: Plan {
                seed: 0,
                q: 0.1,
                warmup: 0,
                batches: 2,
                batch_cycles: 10,
                reset: 0,
            },
            period: 10.0,
            nets: vec![
                net_sim(0.1, 0.3),
                net_sim(0.5, 0.3),
                net_sim(2.0, 0.5),
                net_sim(0.0, 0.0),
                net_sim(0.0, 0.0),
                net_sim(0.0, 0.0),
            ],
        };
        let pass = vec![false, false, true, true];
        let mut flops = vec![
            flop("s", "slow", pass.clone()),
            flop("f", "fast", pass.clone()),
            // Holds its state: no leaf value changes it, the rule is undefined.
            flop("h", "slow", vec![false, true, false, true]),
            // A leaf that is no net.
            flop("m", "gone", pass.clone()),
        ];
        flops[2].q = Some("q_h".to_owned());
        let mut nocone = flop("c", "slow", pass);
        nocone.cone = None;
        flops.push(nocone);
        let mut noq = flop("o", "slow", vec![false, false, true, true]);
        noq.q = None;
        flops.push(noq);
        let some = vec![Some(0.0); nets.len()];
        let (ev, skips) = evaluate_class(&sim, &nets, &flops, Class::Plain, &some, &some);
        assert_eq!(ev.len(), 2);
        assert_eq!(ev[0].name, "s");
        assert!(ev[0].bound_active(), "{:?}", ev[0].rule);
        assert!((ev[0].rule.change - 0.01).abs() < 1e-12, "{:?}", ev[0].rule);
        assert!(
            (ev[0].rule.closed - 0.042).abs() < 1e-12,
            "{:?}",
            ev[0].rule
        );
        assert!((ev[0].rule.density - 0.01).abs() < 1e-12);
        assert_eq!(ev[1].name, "f");
        assert!(!ev[1].bound_active(), "{:?}", ev[1].rule);
        assert!((ev[1].rule.density - 0.05).abs() < 1e-12);
        assert_eq!(skips.undefined, ["h"]);
        assert_eq!(skips.net_missing, ["m"]);
        assert_eq!(skips.no_cone, ["c"]);
        assert_eq!(skips.no_output, ["o"]);
        // `siliconcraft` without a value for the output of a flop leaves it out as a net without a value.
        let mut od = some.clone();
        od[3] = None;
        let (ev, skips) = evaluate_class(&sim, &nets, &flops, Class::Plain, &od, &some);
        assert_eq!(ev.len(), 1);
        assert_eq!(skips.net_missing, ["s", "m"]);
    }

    #[test]
    fn a_flop_without_a_reset_is_one_of_the_dfx_family() {
        assert!(!has_reset("sky130_fd_sc_hd__dfxtp_1"));
        assert!(!has_reset("sky130_fd_sc_hd__edfxtp_1"));
        assert!(!has_reset("sky130_fd_sc_hd__dfxbp_2"));
        assert!(has_reset("sky130_fd_sc_hd__dfrtp_1"));
        assert!(has_reset("sky130_fd_sc_hd__dfstp_4"));
    }

    #[test]
    fn the_lag_one_correlation_of_a_series() {
        assert!((lag1(&[1.0, 2.0, 1.0, 2.0, 1.0, 2.0]) + 0.833_333).abs() < 1e-5);
        assert!(lag1(&[1.0, 2.0, 3.0, 4.0, 5.0]) > 0.39);
        assert_eq!(lag1(&[2.0, 2.0, 2.0]), 0.0);
    }

    /// A net that a tool had to print and did not is named with its class, and a net that no
    /// cell drives need not be in the dump of the reference tool.
    #[test]
    fn nets_without_a_value_are_named_per_class_and_side() {
        let class = [1, 1, 10, 7];
        let names = class_names();
        let net_names = ["a", "b", "c", "port"];
        let full = [Some(1.0); 4];
        let sta_d = [Some(1.0), None, None, None];
        let must = [true, true, true, false];
        let sides = [
            Side {
                name: "sc",
                density: &full,
                prob: &full,
                expected: &[true; 4],
            },
            Side {
                name: "OpenSTA",
                density: &sta_d,
                prob: &sta_d,
                expected: &must,
            },
        ];
        let out = net_matching(&class, &names, &sides, &net_names);
        assert_eq!(
            out,
            [
                "OpenSTA has no value for 1 of 2 nets of the class `register file`, first: b",
                "OpenSTA has no value for 1 of 1 nets of the class `combinational depth 1`, \
                 first: c",
            ]
        );
    }
}
