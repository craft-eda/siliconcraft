//! The stages of a design for the SPICE bench: extraction from a timing path dump and the
//! seeded stratified sample.
//!
//! One stage is one driver pin, one enabled arc into it and one output edge. The input slew
//! comes from the dump of the timer under test (`paths.json` of `timing.report`: the slew at
//! the input pin of each cell on the path), so every side of the comparison sees the same
//! input. A hook for the dump of another timer is the file with the same layout.

use std::collections::BTreeMap;

use anyhow::{Context, Result};
use sc_db::LibSet;
use sc_timing::Rf;
use sc_timing::delay::{DelayMode, PackedLib, PinFunc, calc};
use sc_timing::wire::pi::{Pi, pi_model};
use serde::{Deserialize, Serialize};

use super::Network;
use crate::timing::extract;
use crate::timing::stages::{BUCKETS_UM, bucket};

/// The step of the delay slope that gives the driver resistance, in fF.
pub const SECANT_FF: f64 = 1.0;

/// One stage of a design.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Stage {
    /// The output pin of the driver, as the dump and the SPEF name it.
    pub driver: String,
    /// The Liberty cell.
    pub cell: String,
    /// The switching input pin of the cell.
    pub from: String,
    /// The output pin of the cell.
    pub to: String,
    /// The edge at the input pin.
    pub in_rise: bool,
    /// The edge at the output pin.
    pub out_rise: bool,
    /// The slew at the input pin in ps.
    pub in_slew_ps: f64,
    /// The other inputs of the cell, 0 or 1.
    pub side: BTreeMap<String, u8>,
    /// The arc is on one of the worst paths.
    pub worst: bool,
}

impl Stage {
    /// The edge at the output pin.
    #[must_use]
    pub fn out_edge(&self) -> Rf {
        if self.out_rise { Rf::Rise } else { Rf::Fall }
    }

    /// The name in reports.
    #[must_use]
    pub fn name(&self) -> String {
        format!(
            "{} {}{}>{}",
            self.driver,
            self.from,
            if self.in_rise { "r" } else { "f" },
            if self.out_rise { "r" } else { "f" }
        )
    }
}

#[derive(Deserialize)]
struct Dump {
    /// The setup paths, worst first, one per endpoint.
    setup: Vec<DumpPath>,
}

#[derive(Deserialize)]
struct DumpPath {
    points: Vec<DumpPoint>,
}

#[derive(Deserialize)]
struct DumpPoint {
    kind: String,
    name: String,
    cell: Option<String>,
    slew: Option<f64>,
    edge: String,
}

/// The instance part of a pin name.
fn inst_of(pin: &str) -> Option<&str> {
    pin.rsplit_once('/').map(|(i, _)| i)
}

/// Stages from the path dump, in the order of first appearance, and the arcs left out by
/// reason.
///
/// # Errors
/// The dump is not JSON of the layout of `timing.report`.
pub fn from_dump(
    json: &str,
    set: &LibSet,
    lib: &PackedLib,
    worst_paths: usize,
) -> Result<(Vec<Stage>, BTreeMap<String, usize>)> {
    let dump: Dump =
        serde_json::from_str(json).map_err(|e| anyhow::anyhow!("the path dump: {e}"))?;
    let mut left: BTreeMap<String, usize> = BTreeMap::new();
    let mut out: Vec<Stage> = Vec::new();
    let mut seen: BTreeMap<(String, String, bool, bool), usize> = BTreeMap::new();
    for (pi, path) in dump.setup.iter().enumerate() {
        for w in path.points.windows(2) {
            let (a, b) = (&w[0], &w[1]);
            if a.kind != "pin" || b.kind != "pin" {
                continue;
            }
            let (Some(ia), Some(ib)) = (inst_of(&a.name), inst_of(&b.name)) else {
                continue;
            };
            if ia != ib || a.name == b.name {
                continue;
            }
            let (Some(cell), Some(slew)) = (&a.cell, a.slew) else {
                continue;
            };
            let in_rise = a.edge == "rise";
            let out_rise = b.edge == "rise";
            let key = (b.name.clone(), a.name.clone(), in_rise, out_rise);
            if let Some(&i) = seen.get(&key) {
                out[i].worst |= pi < worst_paths;
                continue;
            }
            let from = a.name[ia.len() + 1..].to_owned();
            let to = b.name[ib.len() + 1..].to_owned();
            match sensitise(set, lib, cell, &from, &to, in_rise, out_rise) {
                Ok(side) => {
                    seen.insert(key, out.len());
                    out.push(Stage {
                        driver: b.name.clone(),
                        cell: cell.clone(),
                        from,
                        to,
                        in_rise,
                        out_rise,
                        in_slew_ps: slew,
                        side,
                        worst: pi < worst_paths,
                    });
                }
                Err(why) => *left.entry(why.to_owned()).or_default() += 1,
            }
        }
    }
    out.sort_by_cached_key(Stage::name);
    Ok((out, left))
}

/// The first assignment of the other inputs, in pin order, that makes the output follow the
/// input with the observed edges; or the reason it cannot be done.
pub fn sensitise(
    set: &LibSet,
    lib: &PackedLib,
    cell: &str,
    from: &str,
    to: &str,
    in_rise: bool,
    out_rise: bool,
) -> std::result::Result<BTreeMap<String, u8>, &'static str> {
    let id = set.cell(cell).ok_or("cell not in the library")?;
    let pins = lib.pins_of(id);
    let from_i = pins
        .iter()
        .position(|p| p.name == from)
        .ok_or("input pin not in the library")?;
    let to_i = pins
        .iter()
        .position(|p| p.name == to)
        .ok_or("output pin not in the library")?;
    let f = pins[to_i]
        .func
        .ok_or("output without a function (sequential or special)")?;
    if pins.iter().filter(|p| p.func.is_some()).count() > 1 {
        return Err("cell with several outputs");
    }
    let names: Vec<String> = pins.iter().map(|p| p.name.clone()).collect();
    assign(&f, &names, from_i, in_rise, out_rise)
}

/// The first assignment of the other inputs of the function `f` (over the pins `names`), by
/// the binary order of the variables, with which input pin `from_i` rising (`in_rise`) or
/// falling moves the output to `out_rise`.
fn assign(
    f: &PinFunc,
    names: &[String],
    from_i: usize,
    in_rise: bool,
    out_rise: bool,
) -> std::result::Result<BTreeMap<String, u8>, &'static str> {
    let n = usize::from(f.n);
    let vars = &f.vars[..n];
    let k = vars
        .iter()
        .position(|&v| usize::from(v) == from_i)
        .ok_or("input not in the function of the output")?;
    let others: Vec<usize> = (0..n).filter(|&i| i != k).collect();
    for m in 0..(1_u32 << others.len()) {
        let mut row = 0_u32;
        for (j, &i) in others.iter().enumerate() {
            if m >> j & 1 == 1 {
                row |= 1 << i;
            }
        }
        let before = f.at(row | (u32::from(!in_rise) << k));
        let after = f.at(row | (u32::from(in_rise) << k));
        if before != after && after == out_rise {
            return Ok(others
                .iter()
                .enumerate()
                .map(|(j, &i)| {
                    (
                        names[usize::from(vars[i])].clone(),
                        u8::from(m >> j & 1 == 1),
                    )
                })
                .collect());
        }
    }
    Err("no input assignment sensitises the arc with these edges")
}

/// The class of a stage by what its load does to the driver (row 3 of the plan, with the
/// driver resistance of the delay slope).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum Case {
    /// The wire resistance is negligible against the driver.
    Capacitive,
    /// `R_pi / Rd` below 0.1.
    Shield01,
    /// `R_pi / Rd` from 0.1 to 1.
    Shield1,
    /// `R_pi / Rd` above 1.
    ShieldMore,
    /// The near capacitance is under a thousandth of the far one.
    NearPole,
}

/// The load of a stage as the timers see it.
pub struct Load {
    /// The network.
    pub net: Network,
    /// The pin capacitance in fF by node.
    pub pin_c: Vec<f64>,
    /// The total load in fF.
    pub total: f64,
    /// The pi model of the load.
    pub pi: Pi,
    /// The driver resistance from the delay slope over [`SECANT_FF`], in kOhm.
    pub rd: f64,
    /// The class.
    pub case: Case,
}

/// The load of `stage` from its net of the SPEF.
///
/// # Errors
/// No net, a loop in the resistors, a sink cell not in the library, or no table.
pub fn load(
    stage: &Stage,
    nets: &BTreeMap<String, usize>,
    all: &[extract::Net],
    cells: &BTreeMap<String, String>,
    set: &LibSet,
    lib: &PackedLib,
) -> Result<Load> {
    let &ni = nets
        .get(&stage.driver)
        .with_context(|| format!("no net driven by {}", stage.driver))?;
    let net = Network::from_spef(&all[ni], cells)?;
    let out = stage.out_edge();
    let mut pin_c = vec![0.0; net.node_count];
    for s in &net.sinks {
        if s.cell.is_empty() {
            continue;
        }
        let sid = set
            .cell(&s.cell)
            .with_context(|| format!("no cell {}", s.cell))?;
        let sp = lib.pins_of(sid);
        let i = sp
            .iter()
            .position(|p| p.name == s.pin)
            .with_context(|| format!("{} has no pin {}", s.cell, s.pin))?;
        pin_c[s.node] += sp[i].cap_ff[out.idx()];
    }
    let (tree, _) = net.tree(&pin_c)?;
    let total = net.wire_total() + pin_c.iter().sum::<f64>();
    let (pi, fb) = pi_model(&tree);
    if let Some(f) = fb {
        anyhow::bail!("pi model: {f:?}");
    }
    let id = set.cell(&stage.cell).context("driver cell")?;
    let pins = lib.pins_of(id);
    let idx = |n: &str| pins.iter().position(|p| p.name == n);
    let (fi, ti) = (
        idx(&stage.from).context("input pin")?,
        idx(&stage.to).context("output pin")?,
    );
    let arc = lib
        .arcs_of(id)
        .iter()
        .find(|a| usize::from(a.from_pin) == fi && usize::from(a.to_pin) == ti)
        .context("no arc")?;
    let c = calc(DelayMode::Correlate);
    let d0 = c
        .arc(lib, arc, stage.in_slew_ps, total, out)
        .context("no table at the total load")?
        .delay;
    let d1 = c
        .arc(lib, arc, stage.in_slew_ps, total + SECANT_FF, out)
        .context("no table at the total load")?
        .delay;
    let rd = ((d1 - d0) / SECANT_FF).abs() * (100.0 / pins[ti].thresholds.output[out.idx()]).ln();
    let case = class(pi, rd);
    Ok(Load {
        net,
        pin_c,
        total,
        pi,
        rd,
        case,
    })
}

/// The class of a pi behind a driver of resistance `rd`.
#[must_use]
pub fn class(pi: Pi, rd: f64) -> Case {
    if rd <= 1e-5 || pi.r < 1e-3 * rd || pi.c1 <= 0.0 || pi.c1 < 1e-3 * pi.c2 {
        Case::Capacitive
    } else if pi.c2 < 1e-3 * pi.c1 {
        Case::NearPole
    } else if pi.r / rd < 0.1 {
        Case::Shield01
    } else if pi.r / rd <= 1.0 {
        Case::Shield1
    } else {
        Case::ShieldMore
    }
}

/// The stratum of a stage: class, fanout class and wire length class.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct Stratum {
    /// The class of the load.
    pub case: Case,
    /// 0: one sink, 1: 2 to 4, 2: 5 to 16, 3: more.
    pub fanout: u8,
    /// The bucket of `stages::BUCKETS_UM` of the wire length.
    pub length: u8,
}

impl Stratum {
    /// The stratum of a load with `sinks` sinks and `wire_c` fF of wire, at `c_per_um` fF/um.
    #[must_use]
    pub fn of(case: Case, sinks: usize, wire_c: f64, c_per_um: f64) -> Stratum {
        Stratum {
            case,
            fanout: match sinks {
                0..=1 => 0,
                2..=4 => 1,
                5..=16 => 2,
                _ => 3,
            },
            length: u8::try_from(bucket(wire_c / c_per_um)).unwrap_or(u8::MAX),
        }
    }

    /// A class that is rare and taken whole (up to [`RARE_TAKE`]): the near pole case, more
    /// than 16 sinks, the longest bucket.
    #[must_use]
    pub fn rare(&self) -> bool {
        self.case == Case::NearPole
            || self.fanout == 3
            || usize::from(self.length) == BUCKETS_UM.len()
    }
}

/// The least number of stages of a stratum.
pub const MIN_TAKE: usize = 5;
/// The most stages of a rare stratum that are all taken.
pub const RARE_TAKE: usize = 50;

/// The next value of the stream of SplitMix64.
fn splitmix(state: &mut u64) -> u64 {
    *state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
    let mut z = *state;
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}

/// The indices to simulate: from each stratum `max(MIN_TAKE, share of n)` stages, a rare
/// stratum up to [`RARE_TAKE`], drawn with a seeded partial shuffle, and every index in
/// `always`. `strata[i]` is the stratum of stage `i`; the result is sorted.
#[must_use]
pub fn pick(strata: &[Option<Stratum>], always: &[usize], n: usize, seed: u64) -> Vec<usize> {
    let mut by: BTreeMap<Stratum, Vec<usize>> = BTreeMap::new();
    for (i, s) in strata.iter().enumerate() {
        if let Some(s) = s {
            by.entry(*s).or_default().push(i);
        }
    }
    let total: usize = by.values().map(Vec::len).sum();
    let mut chosen: Vec<usize> = always.to_vec();
    let mut state = seed;
    for (s, list) in &by {
        let share = (n * list.len()).div_ceil(total.max(1));
        let take = if s.rare() {
            list.len().min(RARE_TAKE)
        } else {
            share.max(MIN_TAKE).min(list.len())
        };
        let mut l = list.clone();
        for k in 0..take.min(l.len()) {
            let rest = (l.len() - k) as u64;
            let j = k + usize::try_from(splitmix(&mut state) % rest).unwrap_or(0);
            l.swap(k, j);
        }
        chosen.extend_from_slice(&l[..take.min(l.len())]);
    }
    chosen.sort_unstable();
    chosen.dedup();
    chosen
}

/// The seeded decision whether stage `i` is run again at a tenth of the step: two in a hundred.
#[must_use]
pub fn rerun(seed: u64, i: usize) -> bool {
    let mut s = seed ^ 0xa5a5_a5a5_5a5a_5a5a ^ (i as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15);
    splitmix(&mut s) % 100 < 2
}

#[cfg(test)]
mod tests {
    use super::*;

    fn st(case: Case, fanout: u8, length: u8) -> Option<Stratum> {
        Some(Stratum {
            case,
            fanout,
            length,
        })
    }

    #[test]
    fn the_pick_is_seeded_and_covers_every_stratum() {
        let mut strata = Vec::new();
        for _ in 0..200 {
            strata.push(st(Case::Capacitive, 0, 0));
        }
        for _ in 0..30 {
            strata.push(st(Case::Shield1, 1, 1));
        }
        for _ in 0..3 {
            strata.push(st(Case::NearPole, 0, 0));
        }
        let a = pick(&strata, &[], 20, 7);
        assert_eq!(a, pick(&strata, &[], 20, 7));
        assert_ne!(a, pick(&strata, &[], 20, 8));
        // The rare stratum is taken whole; the others at least MIN_TAKE.
        assert_eq!(a.iter().filter(|&&i| i >= 230).count(), 3);
        assert!(a.iter().filter(|&&i| (200..230).contains(&i)).count() >= MIN_TAKE);
        assert!(a.iter().filter(|&&i| i < 200).count() >= MIN_TAKE);
        // An index that must run is in the result.
        assert!(pick(&strata, &[17], 20, 7).contains(&17));
    }

    fn func(n: u8, vars: [u16; 6], bits: u64) -> PinFunc {
        PinFunc { n, vars, bits }
    }

    #[test]
    fn the_side_inputs_make_the_output_follow_the_edge() {
        let names: Vec<String> = ["A", "B", "Y"].iter().map(|s| (*s).to_owned()).collect();
        // Y = !(A & B): rows 0..3 give 1, 1, 1, 0.
        let nand = func(2, [0, 1, 0, 0, 0, 0], 0b0111);
        let side = assign(&nand, &names, 0, true, false).unwrap();
        assert_eq!(side, BTreeMap::from([("B".to_owned(), 1)]));
        // A falling gives Y rising with B at 1 too.
        assert_eq!(assign(&nand, &names, 0, false, true).unwrap(), side);
        // The NAND cannot be made to rise with A rising.
        assert!(assign(&nand, &names, 0, true, true).is_err());
        // Y = A ^ B: with A rising, B at 0 gives a rising output and B at 1 a falling one.
        let xor = func(2, [0, 1, 0, 0, 0, 0], 0b0110);
        assert_eq!(
            assign(&xor, &names, 0, true, true).unwrap(),
            BTreeMap::from([("B".to_owned(), 0)])
        );
        assert_eq!(
            assign(&xor, &names, 0, true, false).unwrap(),
            BTreeMap::from([("B".to_owned(), 1)])
        );
        // The input must be a variable of the function.
        assert!(assign(&nand, &names, 2, true, false).is_err());
    }

    #[test]
    fn the_class_follows_the_shielding() {
        let pi = |r: f64| Pi {
            c1: 10.0,
            r,
            c2: 5.0,
        };
        assert_eq!(class(pi(0.05), 1.0), Case::Shield01);
        assert_eq!(class(pi(0.1), 1.0), Case::Shield1);
        assert_eq!(class(pi(0.5), 1.0), Case::Shield1);
        assert_eq!(class(pi(2.0), 1.0), Case::ShieldMore);
        assert_eq!(class(pi(0.0005), 1.0), Case::Capacitive);
        let near = Pi {
            c1: 10.0,
            r: 1.0,
            c2: 0.001,
        };
        assert_eq!(class(near, 1.0), Case::NearPole);
    }

    #[test]
    fn two_in_a_hundred_are_rerun() {
        let n = (0..20000).filter(|&i| rerun(1, i)).count();
        assert!((300..500).contains(&n), "{n}");
    }
}
