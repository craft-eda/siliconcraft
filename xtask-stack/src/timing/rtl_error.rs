//! The error of the propagation against the replay (`bench timing-correlate --design
//! ibex.minimal --rtl-trace`, after the exact check).
//!
//! The replay of the RTL trace on the routed netlist is exact for zero delay (the exact check), so
//! it is the reference for the activity that `power.report` propagates. For each program:
//!
//! - **(a) register leaves given.** The matched input ports and the outputs of the matched flops
//!   take their replayed density and probability (`activity` of `power.report`), every other net
//!   is propagated. This is the propagation through the logic between registers.
//! - **(b) ports given.** The matched input ports alone take their replayed values; the registers
//!   take the register rule and the rest is propagated. This is the vectorless estimate for a
//!   given input workload.
//! - **(c) default.** Every input port takes the default of the power knobs (the first
//!   `power.report` of the flow). Printed for the power only.
//! - **(d) flops propagated.** Every simulated net but the flop outputs takes its replayed value,
//!   so a flop output is the register rule on exact inputs (the case of the random-input
//!   simulation), per class of flop.
//! - **replay.** `power.replay` of the same trace, then `power.report`.
//!
//! The three runs and the replay are steps of one `siliconcraft` flow (the flow of `--power` and these
//! steps), so the power model is the same in all of them. Each net the replay simulates is
//! compared by its density ratio and its probability difference, by role (port, flop output,
//! derived) and, for derived nets, by the logic depth from the nearest given net (the least
//! number of combinational cells on a path from a matched port or a flop output), and by the most
//! cells on a path (the level). The one-step measure (`rtl_step`) applies the formula to one cell
//! with exact inputs, so the error of the formula and the error a cone accumulates are told apart.
//! The nets the replay does not simulate are a class of their own with their count and first
//! names. The power of every run is compared by group and part. `OpenSTA` is run on the same
//! traces in `rtl_sta`.
//!
//! Every run checks itself before it reports: the replay step of the flow equals the replay of the
//! bench, every given net of (a), (b) and (d) takes its replayed value ([`given_mismatch`]), the
//! one-step value of a net whose inputs are all given equals the value of (a), and the VCD files
//! hold the same values as the FST files ([`vcd_check`]). A failed check fails the run, with or
//! without knobs.
//!
//! Work folder: `out/timing/ibex.minimal/rtl-trace/power/`. Limits: `[[replay]]` of
//! `bench/reference/timing.toml`.

use std::collections::{BTreeMap, HashMap};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use sc_db::library::{PinDirection, PinUse};
use sc_replay::netlist::NONE;
use sc_replay::{NetClass, NetCount, Netlist, Params};
use sc_wave::Wave;
use serde::Deserialize;

use super::Tools;
use super::extracted::{DESIGN, LIMITS, setup_in};
use super::power::{GROUPS, activity_list, ours_in, power_knobs, read_nets, rel};
use super::rtl_exact::CLOCK;
use super::rtl_step::{self, FlopClass, Skip, Step};
use super::rtl_trace::{SCOPE, reset_release};
use super::stats::quantile;

/// A density below this, in toggles per ns, is no activity (one toggle in 10^9 ns).
const IDLE: f64 = 1e-9;

/// The share of the density that a value may differ from the replay and still count as equal.
const NEAR: f64 = 0.1;

/// The factor of the second tolerance: from half to twice the replayed density.
const FACTOR: f64 = 2.0;

/// The smallest count of toggles of a net that is named among the worst (a net with fewer toggles
/// has no stable ratio).
const WORST_TOGGLES: f64 = 20.0;

/// The nets named in each list of the worst.
const WORST: usize = 8;

/// The groups whose power is a measured value: the groups with power in this design and the total
/// (the macros and the I/O groups are 0 on both sides and are in the tables only).
pub(super) const MEASURED_GROUPS: [&str; 4] =
    ["clock_network", "registers", "combinational", "total"];

/// The parts of the power in the order of a row of [`ours_in`].
pub(super) const PARTS: [&str; 4] = ["internal", "switching", "leakage", "total"];

/// A program of the testbench with its traces.
pub(super) struct Program {
    pub name: String,
    /// The RTL trace as FST (the replay reads it) and as VCD (the reference tool reads it).
    pub rtl_fst: PathBuf,
    pub rtl_vcd: PathBuf,
    /// The gate-level trace as VCD.
    pub gate_vcd: PathBuf,
}

/// What a net is for the propagation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Role {
    /// A matched input port: given in (a) and (b).
    Port,
    /// An output of a matched flop: given in (a), a register rule in (b).
    FlopOut,
    /// Any other simulated net: propagated in both.
    Derived,
}

/// A net the replay simulates.
#[derive(Clone, Debug)]
pub(super) struct NetRec {
    pub name: String,
    pub role: Role,
    /// The least number of combinational cells from a given net, `None` for a net no given net
    /// reaches (a constant).
    pub depth: Option<u32>,
    /// The most combinational cells on a path from a given net (the level), `None` for a net
    /// in or after a combinational loop, and for a net no given net reaches.
    pub level: Option<u32>,
    /// The replayed density in toggles per ns and probability.
    pub d: f64,
    pub p: f64,
    /// The driver pin of the net as `<instance>/<pin>` (a cell output), `None` for a port and for
    /// a net no cell drives.
    pub driver: Option<String>,
    /// The library cell of the combinational driver.
    pub cell: Option<String>,
    /// The module group of the net, see [`rtl_step::module_group`].
    pub group: String,
    /// The one-step value: the formula of the cell on the replayed inputs.
    pub step: Step,
    /// Every net the driving cell reads is a given net (a port or a flop output).
    pub inputs_given: bool,
    /// The class of the flop of a flop output.
    pub flop: Option<FlopClass>,
}

/// The replay of one program.
pub(super) struct Analysis {
    pub name: String,
    /// The first and the last edge of the window and the cycles, in ticks of the trace.
    pub begin: u64,
    pub first_edge: u64,
    pub last_edge: u64,
    pub cycles: u64,
    /// The duration of the replay in ns.
    pub ns: f64,
    /// Every net the replay simulates, in net order.
    pub nets: Vec<NetRec>,
    /// The nets it does not simulate: the class, the count and the first names.
    pub other: Vec<(NetClass, u64, Vec<String>)>,
    /// The nets of the netlist.
    pub all_nets: usize,
    /// The period of the clock in ns (from the first to the last edge over the cycles between).
    pub period_ns: f64,
    /// One tick of the trace in femtoseconds.
    pub tick_fs: u64,
    /// The class of every net the replay does not simulate, by name.
    pub other_nets: HashMap<String, NetClass>,
    /// The port bits of the top module: the name and whether it is an input.
    pub ports: Vec<(String, bool)>,
    /// The names of the flop instances.
    pub flops: std::collections::HashSet<String>,
    /// The activities of (a), (b) and (d) for `power.report`.
    pub a_acts: Vec<(String, f64, f64)>,
    pub b_acts: Vec<(String, f64, f64)>,
    pub d_acts: Vec<(String, f64, f64)>,
    /// The counts of the replay of the FST, by net position of the netlist.
    pub counts: Vec<Option<NetCount>>,
    /// The output pins of the cells that are on no net (an unused output).
    pub unconnected_outputs: u64,
}

/// The least number of cells from a source to every net, by breadth first search: `readers[n]` are
/// the instances that read net `n`, `outs[k]` the nets instance `k` drives. `None` for a net that
/// no source reaches.
pub(super) fn depths(
    nets: usize,
    readers: &[Vec<u32>],
    outs: &[Vec<u32>],
    sources: &[usize],
) -> Vec<Option<u32>> {
    let mut depth: Vec<Option<u32>> = vec![None; nets];
    let mut level: Vec<usize> = Vec::new();
    for &s in sources {
        if depth[s].is_none() {
            depth[s] = Some(0);
            level.push(s);
        }
    }
    let mut d = 0;
    while !level.is_empty() {
        d += 1;
        let mut next = Vec::new();
        for &n in &level {
            for &k in &readers[n] {
                for &o in &outs[k as usize] {
                    let o = o as usize;
                    if depth[o].is_none() {
                        depth[o] = Some(d);
                        next.push(o);
                    }
                }
            }
        }
        level = next;
    }
    depth
}

/// The combinational cells as a graph over nets.
struct Wiring {
    /// The instances that read each net, one entry per pin.
    readers: Vec<Vec<u32>>,
    /// The nets each instance reads, one entry per pin.
    ins: Vec<Vec<u32>>,
    /// The nets each instance drives.
    outs: Vec<Vec<u32>>,
}

/// The wiring of the combinational cells of `nl`.
#[allow(
    clippy::cast_possible_truncation,
    reason = "the rows of the design are u32"
)]
fn graph(nl: &Netlist<'_>) -> Wiring {
    let mut seq = vec![false; nl.insts.len()];
    for &k in &nl.flops {
        seq[k as usize] = true;
    }
    for &(k, _) in &nl.other {
        seq[k as usize] = true;
    }
    let mut readers: Vec<Vec<u32>> = vec![Vec::new(); nl.nets.len()];
    let mut ins: Vec<Vec<u32>> = vec![Vec::new(); nl.insts.len()];
    let mut outs: Vec<Vec<u32>> = vec![Vec::new(); nl.insts.len()];
    for k in 0..nl.insts.len() {
        if seq[k] {
            continue;
        }
        let m = nl.master(k);
        for (pi, &n) in nl.pins(k).iter().enumerate() {
            if n == NONE {
                continue;
            }
            let p = &m.pins[pi];
            if matches!(p.use_, PinUse::Power | PinUse::Ground) {
                continue;
            }
            match p.direction {
                PinDirection::Input => {
                    readers[n as usize].push(k as u32);
                    ins[k].push(n);
                }
                PinDirection::Output => outs[k].push(n),
                _ => {}
            }
        }
    }
    Wiring { readers, ins, outs }
}

/// The level of every net: the most cells on a path from a net that no combinational cell drives
/// and that is in `given` (level 0), by the order of the cells (Kahn). A cell none of whose
/// inputs has a level (a tie cell) has none, and a cell in a loop is never reached.
pub(super) fn levels(
    nets: usize,
    readers: &[Vec<u32>],
    ins: &[Vec<u32>],
    outs: &[Vec<u32>],
    given: &[bool],
) -> Vec<Option<u32>> {
    let mut level: Vec<Option<u32>> = vec![None; nets];
    let mut driven = vec![false; nets];
    for o in outs.iter().flatten() {
        driven[*o as usize] = true;
    }
    for n in 0..nets {
        if given[n] && !driven[n] {
            level[n] = Some(0);
        }
    }
    let mut pending: Vec<usize> = ins
        .iter()
        .map(|v| v.iter().filter(|&&n| driven[n as usize]).count())
        .collect();
    let mut queue: Vec<usize> = (0..ins.len()).filter(|&k| pending[k] == 0).collect();
    let mut head = 0;
    while head < queue.len() {
        let k = queue[head];
        head += 1;
        let l = ins[k].iter().filter_map(|&n| level[n as usize]).max();
        for &o in &outs[k] {
            let o = o as usize;
            level[o] = l.map(|l| l + 1);
            for &r in &readers[o] {
                pending[r as usize] -= 1;
                if pending[r as usize] == 0 {
                    queue.push(r as usize);
                }
            }
        }
    }
    level
}

/// The replay of the trace `file` from the release of its reset: the first tick of the window and
/// the replay.
///
/// # Errors
/// A trace that does not replay.
pub(super) fn replay_of(nl: &Netlist<'_>, file: &Path) -> Result<(u64, sc_replay::Replay)> {
    let wave = Wave::open(file).map_err(|d| anyhow::anyhow!("{}", d.message))?;
    let begin = reset_release(&wave)?;
    let mut params = Params::new(SCOPE, CLOCK);
    params.begin = Some(begin);
    let rep = sc_replay::replay(nl, &wave, &params)
        .map_err(|d| anyhow::anyhow!("{}: {}", d.code().as_str(), d.message))?;
    Ok((begin, rep))
}

/// The replay of `p`, the roles and depths of its nets and the activities of (a), (b) and (d).
///
/// # Errors
/// A trace that does not replay.
#[allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::too_many_lines,
    reason = "one pass: the replay, the sources, the depths, the rows; positions of nets are u32"
)]
pub(super) fn analyse(nl: &Netlist<'_>, p: &Program) -> Result<Analysis> {
    let (begin, rep) = replay_of(nl, &p.rtl_fst)?;
    let ann = rep
        .annotation(nl, &p.rtl_fst.display().to_string(), SCOPE)
        .map_err(|d| anyhow::anyhow!("{}: {}", d.code().as_str(), d.message))?;
    let rows: HashMap<String, (f64, f64)> = (0..ann.len())
        .map(|i| {
            let r = ann.row(i);
            (r.net, (r.density, r.prob))
        })
        .collect();
    // The given nets: the matched input ports and every output of a matched flop.
    let mut role = vec![Role::Derived; nl.nets.len()];
    let mut sources: Vec<usize> = Vec::new();
    for &(pi, _) in &rep.mapping.port_pairs {
        let port = &nl.ports[pi];
        if port.input && port.net != NONE && rep.net(port.net as usize).is_some() {
            role[port.net as usize] = Role::Port;
            sources.push(port.net as usize);
        }
    }
    for &(fi, _) in &rep.mapping.pairs {
        let k = nl.flops[fi] as usize;
        for o in nl.outputs(k) {
            let n = nl.pins(k)[o];
            if n != NONE && rep.net(n as usize).is_some() {
                role[n as usize] = Role::FlopOut;
                sources.push(n as usize);
            }
        }
    }
    let w = graph(nl);
    let depth = depths(nl.nets.len(), &w.readers, &w.outs, &sources);
    let given: Vec<bool> = role.iter().map(|r| *r != Role::Derived).collect();
    let level = levels(nl.nets.len(), &w.readers, &w.ins, &w.outs, &given);
    let drv = rtl_step::drivers(nl);
    // The replayed value of every simulated net, by position: the inputs of the one-step measure.
    let mut val: Vec<Option<(f64, f64)>> = vec![None; nl.nets.len()];
    for (pos, v) in val.iter_mut().enumerate() {
        if rep.net(pos).is_some() {
            let name = nl.net_name(pos);
            *v =
                Some(*rows.get(&name).with_context(|| {
                    format!("the replay annotation has no row for the net {name}")
                })?);
        }
    }
    let steps: Vec<Step> = sc_kernel::map_range(nl.nets.len(), |pos| {
        if role[pos] == Role::Derived && val[pos].is_some() {
            rtl_step::one_step(nl, &val, drv[pos])
        } else {
            Step::Given
        }
    });
    let mut flop_of: HashMap<u32, FlopClass> = HashMap::new();
    for &(fi, _) in &rep.mapping.pairs {
        let k = nl.flops[fi] as usize;
        let class = rtl_step::flop_class(nl, k, &drv);
        for o in nl.outputs(k) {
            flop_of.insert(nl.pins(k)[o], class);
        }
    }
    let seq_pin = seq_drivers(nl);
    let mut nets = Vec::new();
    let (mut a_acts, mut b_acts, mut d_acts) = (Vec::new(), Vec::new(), Vec::new());
    for pos in 0..nl.nets.len() {
        let Some(&(d, pr)) = val[pos].as_ref() else {
            continue;
        };
        let name = nl.net_name(pos);
        match role[pos] {
            Role::Port => {
                a_acts.push((name.clone(), d, pr));
                b_acts.push((name.clone(), d, pr));
                d_acts.push((name.clone(), d, pr));
            }
            Role::FlopOut => a_acts.push((name.clone(), d, pr)),
            Role::Derived => d_acts.push((name.clone(), d, pr)),
        }
        if role[pos] == Role::Derived && depth[pos] == Some(0) {
            bail!("the derived net {name} is at distance 0 from the given nets");
        }
        let driver = drv[pos].map(|(k, o)| {
            format!(
                "{}/{}",
                nl.inst_name(k as usize),
                nl.master(k as usize).pins[o as usize].name
            )
        });
        // A net with no combinational driver may still have an output pin of a flop as driver.
        let driver = driver.or_else(|| seq_pin.get(&(pos as u32)).cloned());
        let inputs_given = drv[pos].is_some_and(|(k, _)| {
            w.ins[k as usize]
                .iter()
                .all(|&n| role[n as usize] != Role::Derived)
        });
        nets.push(NetRec {
            name: name.clone(),
            role: role[pos],
            depth: depth[pos],
            level: level[pos],
            d,
            p: pr,
            driver,
            cell: drv[pos].map(|(k, _)| nl.master(k as usize).name.clone()),
            group: rtl_step::module_group(&name),
            step: steps[pos],
            inputs_given,
            flop: flop_of
                .get(&(pos as u32))
                .copied()
                .filter(|_| role[pos] == Role::FlopOut),
        });
    }
    let other_nets: HashMap<String, NetClass> = (0..nl.nets.len())
        .filter(|&n| rep.net(n).is_none())
        .map(|n| (nl.net_name(n), rep.plan.class[n]))
        .collect();
    let other = rep
        .plan
        .folds
        .iter()
        .enumerate()
        .filter(|(i, _)| NetClass::ALL[*i] != NetClass::Simulated)
        .map(|(i, f)| {
            (
                NetClass::ALL[i],
                f.count,
                f.first.iter().map(|&n| nl.net_name(n as usize)).collect(),
            )
        })
        .collect();
    Ok(Analysis {
        name: p.name.clone(),
        begin,
        first_edge: rep.first_edge,
        last_edge: rep.last_edge,
        cycles: rep.cycles,
        ns: ann.duration_ns(),
        nets,
        other,
        all_nets: nl.nets.len(),
        period_ns: (rep.last_edge - rep.first_edge) as f64 * rep.tick_fs as f64
            / 1e6
            / (rep.cycles - 1) as f64,
        tick_fs: rep.tick_fs,
        other_nets,
        ports: nl.ports.iter().map(|p| (p.name.clone(), p.input)).collect(),
        flops: nl.flops.iter().map(|&k| nl.inst_name(k as usize)).collect(),
        a_acts,
        b_acts,
        d_acts,
        counts: (0..nl.nets.len()).map(|n| rep.net(n)).collect(),
        unconnected_outputs: unconnected_outputs(nl),
    })
}

/// The output pins of the cells (not the supply pins) that are on no net.
fn unconnected_outputs(nl: &Netlist<'_>) -> u64 {
    (0..nl.insts.len())
        .map(|k| {
            let m = nl.master(k);
            nl.pins(k)
                .iter()
                .enumerate()
                .filter(|&(i, &n)| {
                    n == NONE
                        && m.pins[i].direction == PinDirection::Output
                        && !matches!(m.pins[i].use_, PinUse::Power | PinUse::Ground)
                })
                .count() as u64
        })
        .sum()
}

/// The pin `<instance>/<pin>` that each sequential cell output drives, by net position.
fn seq_drivers(nl: &Netlist<'_>) -> HashMap<u32, String> {
    let mut m = HashMap::new();
    for k in nl.flops.iter().copied().chain(nl.other.iter().map(|x| x.0)) {
        let k = k as usize;
        for o in nl.outputs(k) {
            m.entry(nl.pins(k)[o])
                .or_insert_with(|| format!("{}/{}", nl.inst_name(k), nl.master(k).pins[o].name));
        }
    }
    m
}

/// The groups of nets of the tables, in print order. The derived rows are by the least cells from
/// a given net (`depth`), or by the most (`level`, see [`bucket_names`]).
pub(super) const BUCKETS: [&str; 11] = [
    "ports",
    "flop outputs",
    "depth 1",
    "depth 2",
    "depth 3",
    "depth 4",
    "depth 5-8",
    "depth 9-16",
    "depth 17+",
    "no given net",
    "in or after a loop",
];

/// The names of the rows: `depth N` for [`By::Nearest`], `level N` for [`By::Level`].
pub(super) fn bucket_names(by: By) -> Vec<String> {
    BUCKETS
        .iter()
        .map(|b| match by {
            By::Nearest => (*b).to_owned(),
            By::Level => b.replace("depth", "level"),
        })
        .collect()
}

/// The row of a derived net at distance `k` (at least 1) from the given nets.
fn distance_row(k: u32) -> Option<usize> {
    match k {
        0 => None,
        1..=4 => Some(k as usize + 1),
        5..=8 => Some(6),
        9..=16 => Some(7),
        _ => Some(8),
    }
}

/// The table row of a net by its role and its least distance (`depth`) to a given net, or `None`
/// for a derived net at distance 0, which cannot be.
pub(super) fn bucket(role: Role, depth: Option<u32>) -> Option<usize> {
    match (role, depth) {
        (Role::Port, _) => Some(0),
        (Role::FlopOut, _) => Some(1),
        (Role::Derived, None) => Some(9),
        (Role::Derived, Some(k)) => distance_row(k),
    }
}

/// The table row of a net, with the derived nets grouped `by`. A net in or after a combinational
/// loop has no level and is in its own row; a derived net at distance 0 has no row.
pub(super) fn bucket_by(n: &NetRec, by: By) -> Option<usize> {
    match by {
        By::Nearest => bucket(n.role, n.depth),
        By::Level => match (n.role, n.level, n.depth) {
            (Role::Derived, None, Some(_)) => Some(10),
            (Role::Derived, level, _) => bucket(Role::Derived, level),
            (role, ..) => bucket(role, None),
        },
    }
}

/// The errors of a set of nets against the replay.
#[derive(Clone, Debug, Default)]
pub(super) struct Stat {
    pub n: u64,
    /// Nets within 10 % of the replayed density (both idle counts as within).
    pub within10: u64,
    /// Nets from half to twice the replayed density (both idle counts as within).
    pub within2x: u64,
    /// Replay and estimate both idle.
    pub both_idle: u64,
    /// The replay is idle and the estimate is not.
    pub replay_idle: u64,
    /// The estimate is idle and the replay is not.
    pub ours_idle: u64,
    /// The estimate over the replay, for the nets neither of which is idle.
    pub ratios: Vec<f64>,
    /// The probability of the estimate minus the replayed one, every net.
    pub dps: Vec<f64>,
    /// Nets whose estimated density is above one toggle per cycle, which no zero-delay net
    /// reaches.
    pub over_bound: u64,
    /// The sums over the nets of the replayed density, the estimated one and the absolute
    /// difference (toggles per ns): the error weighted by the density.
    pub rep_sum: f64,
    pub est_sum: f64,
    pub abs_sum: f64,
}

impl Stat {
    /// Adds a net: `r` the replayed (density, probability), `o` the estimate.
    pub fn add(&mut self, r: (f64, f64), o: (f64, f64)) {
        self.n += 1;
        self.rep_sum += r.0;
        self.est_sum += o.0;
        self.abs_sum += (o.0 - r.0).abs();
        self.dps.push(o.1 - r.1);
        let (ri, oi) = (r.0 < IDLE, o.0 < IDLE);
        match (ri, oi) {
            (true, true) => {
                self.both_idle += 1;
                self.within10 += 1;
                self.within2x += 1;
            }
            (true, false) => self.replay_idle += 1,
            (false, true) => self.ours_idle += 1,
            (false, false) => {
                let q = o.0 / r.0;
                self.ratios.push(q);
                self.within10 += u64::from((q - 1.0).abs() <= NEAR);
                self.within2x += u64::from((1.0 / FACTOR..=FACTOR).contains(&q));
            }
        }
    }

    /// The share of nets within 10 %, within 2x.
    #[must_use]
    pub fn shares(&self) -> (f64, f64) {
        if self.n == 0 {
            return (f64::NAN, f64::NAN);
        }
        #[allow(clippy::cast_precision_loss, reason = "counts of nets")]
        let n = self.n as f64;
        #[allow(clippy::cast_precision_loss, reason = "counts of nets")]
        (self.within10 as f64 / n, self.within2x as f64 / n)
    }

    /// The error weighted by the replayed density: the sum of `|estimate - replay|` over the sum
    /// of the replayed density, `NaN` when the replay has none.
    #[must_use]
    pub fn werr(&self) -> f64 {
        if self.rep_sum > 0.0 {
            self.abs_sum / self.rep_sum
        } else {
            f64::NAN
        }
    }

    /// The quantile `q` of the ratio.
    #[must_use]
    pub fn ratio(&self, q: f64) -> f64 {
        quantile(&self.ratios, q).unwrap_or(f64::NAN)
    }

    /// The quantile `q` of the absolute probability difference.
    #[must_use]
    pub fn dp_abs(&self, q: f64) -> f64 {
        let a: Vec<f64> = self.dps.iter().map(|x| x.abs()).collect();
        quantile(&a, q).unwrap_or(f64::NAN)
    }
}

/// The estimate of every net of `an`, from a map by name, and the names that the map lacks.
pub(super) struct Cmp {
    /// The estimate of each net of `an.nets`.
    pub est: Vec<Option<(f64, f64)>>,
    pub missing: Vec<String>,
}

/// Looks every net of `an` up in `get`.
pub(super) fn lookup(an: &Analysis, get: &(dyn Fn(&str) -> Option<(f64, f64)> + Sync)) -> Cmp {
    let est = sc_kernel::map_range(an.nets.len(), |i| get(&an.nets[i].name));
    let missing = an
        .nets
        .iter()
        .zip(&est)
        .filter(|(_, e)| e.is_none())
        .map(|(n, _)| n.name.clone())
        .collect();
    Cmp { est, missing }
}

/// The statistics of every bucket, and of the derived and all nets.
pub(super) struct Table {
    pub buckets: Vec<Stat>,
    /// The derived nets with a distance to a given net: the constants are in `no given net` only.
    pub derived: Stat,
    pub all: Stat,
    /// The nets that have no row (a derived net at distance 0); the run fails on any.
    pub invalid: u64,
}

/// Which distance from the given nets the derived nets are grouped by.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum By {
    /// The least number of cells from a given net.
    Nearest,
    /// The most cells on a path from a given net.
    Level,
}

/// Builds the table of `cmp` against the replay in `an`, with the derived nets grouped `by`.
#[allow(
    clippy::many_single_char_names,
    reason = "n is a net, e its estimate, r the replayed pair, o the estimated pair, b a row"
)]
pub(super) fn table(an: &Analysis, cmp: &Cmp, by: By) -> Table {
    let mut t = Table {
        buckets: vec![Stat::default(); BUCKETS.len()],
        derived: Stat::default(),
        all: Stat::default(),
        invalid: 0,
    };
    // One toggle per cycle, in toggles per ns.
    let bound = 1.0 / an.period_ns * (1.0 + 1e-9);
    for (n, e) in an.nets.iter().zip(&cmp.est) {
        let Some(o) = *e else { continue };
        let r = (n.d, n.p);
        let Some(row) = bucket_by(n, by) else {
            t.invalid += 1;
            continue;
        };
        let over = u64::from(o.0 > bound);
        let b = &mut t.buckets[row];
        b.add(r, o);
        b.over_bound += over;
        if n.role == Role::Derived && row != 9 {
            t.derived.add(r, o);
            t.derived.over_bound += over;
        }
        t.all.add(r, o);
        t.all.over_bound += over;
    }
    t
}

/// The rows of `rows` as text: the nets, the shares within 10 % and 2x, the quantiles of the ratio,
/// the idle classes, the nets above one toggle per cycle, the probability difference and the
/// error weighted by the replayed density (`wErr`).
pub(super) fn render_rows(title: &str, rows: &[(String, &Stat)]) -> String {
    let mut out = String::new();
    let _ = writeln!(
        out,
        "    {title}: density ratio (estimate / replay) over the nets neither of which is idle \
         (idle:b both idle, idle:r replay idle, idle:e estimate idle); >1/cyc estimates above one \
         toggle per cycle; probability difference |estimate - replay|; wErr = sum |estimate - \
         replay| / sum replay"
    );
    let _ = writeln!(
        out,
        "      {:<18} {:>6} {:>8} {:>8} {:>6} {:>6} {:>6} {:>7} {:>6} {:>6} {:>6} {:>6} {:>7} {:>6} {:>6} {:>7}",
        "nets",
        "n",
        "in 10%",
        "in 2x",
        "p10",
        "p50",
        "p90",
        "p99",
        "idle:b",
        "idle:r",
        "idle:e",
        ">1/cyc",
        "dp p50",
        "dp p90",
        "dp max",
        "wErr"
    );
    for (name, s) in rows {
        let (a, b) = s.shares();
        let _ = writeln!(
            out,
            "      {name:<18} {:>6} {:>7.1}% {:>7.1}% {:>6.2} {:>6.2} {:>6.2} {:>7.2} {:>6} {:>6} {:>6} {:>6} {:>7.4} {:>6.4} {:>6.4} {:>7.3}",
            s.n,
            100.0 * a,
            100.0 * b,
            s.ratio(0.1),
            s.ratio(0.5),
            s.ratio(0.9),
            s.ratio(0.99),
            s.both_idle,
            s.replay_idle,
            s.ours_idle,
            s.over_bound,
            s.dp_abs(0.5),
            s.dp_abs(0.9),
            s.dp_abs(1.0),
            s.werr()
        );
    }
    out
}

/// The table as text, with the derived rows named for the grouping `by`.
pub(super) fn render_table(title: &str, t: &Table, by: By) -> String {
    let names = bucket_names(by);
    let mut rows: Vec<(String, &Stat)> = Vec::new();
    for (i, name) in names.iter().enumerate() {
        if t.buckets[i].n > 0 {
            rows.push((name.clone(), &t.buckets[i]));
        }
    }
    rows.push(("derived".to_owned(), &t.derived));
    rows.push(("all simulated".to_owned(), &t.all));
    render_rows(title, &rows)
}

/// The worst nets of `cmp`: by the size of the density ratio (nets of at least
/// [`WORST_TOGGLES`] replayed toggles, either direction) and by the density the estimate adds.
pub(super) fn render_worst(an: &Analysis, cmp: &Cmp) -> String {
    let mut by_ratio: Vec<(f64, usize)> = Vec::new();
    let mut by_excess: Vec<(f64, usize)> = Vec::new();
    for (i, (n, e)) in an.nets.iter().zip(&cmp.est).enumerate() {
        let Some(o) = *e else { continue };
        if n.role != Role::Derived {
            continue;
        }
        by_excess.push((o.0 - n.d, i));
        if n.d * an.ns >= WORST_TOGGLES && o.0 >= IDLE {
            by_ratio.push(((o.0 / n.d).ln().abs(), i));
        }
    }
    let mut out = String::new();
    for (title, list) in [
        ("largest ratio (either way)", &mut by_ratio),
        ("largest density added (toggles per ns)", &mut by_excess),
    ] {
        list.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
        let _ = writeln!(out, "      worst, {title}:");
        for &(_, i) in list.iter().take(WORST) {
            let (n, o) = (&an.nets[i], cmp.est[i].unwrap_or((f64::NAN, f64::NAN)));
            let _ = writeln!(
                out,
                "        {} depth {} replay {:.5} / {:.4}, estimate {:.5} / {:.4}",
                n.name,
                n.depth.map_or("-".to_owned(), |d| d.to_string()),
                n.d,
                n.p,
                o.0,
                o.1
            );
        }
    }
    out
}

/// The power of one run: by group (and `total`), the four parts in nW.
pub(super) type Power = BTreeMap<String, [f64; 4]>;

/// The table of the power of the runs against the first one.
pub(super) fn render_power(
    title: &str,
    reference: (&str, &Power),
    runs: &[(&str, &Power)],
) -> String {
    let mut out = String::new();
    let _ = writeln!(
        out,
        "    {title} (nW; relative error against {}):",
        reference.0
    );
    let mut head = format!("      {:<14} {:<10} {:>13}", "group", "part", reference.0);
    for (n, _) in runs {
        let _ = write!(head, " {n:>13} {:>8}", "error");
    }
    let _ = writeln!(out, "{head}");
    for key in GROUPS.iter().map(|g| g.0).chain(["total"]) {
        for (i, part) in PARTS.iter().enumerate() {
            let r = reference.1[key][i];
            let mut line = format!("      {key:<14} {part:<10} {r:>13.2}");
            for (_, p) in runs {
                let v = p[key][i];
                let _ = write!(line, " {v:>13.2} {:>+7.1}%", 100.0 * rel(v, r));
            }
            let _ = writeln!(out, "{line}");
        }
    }
    out
}

/// A power step of the flow of one program.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Tag {
    /// (b) ports given.
    B,
    /// (a) ports and flop outputs given.
    A,
    /// (d) every net but the flop outputs given.
    D,
    /// The replay.
    Replay,
    /// The replay without the counts of the cells (`cell_counts = false`): the model of the
    /// power of an instance on the same exact activity.
    Model,
}

impl Tag {
    /// The letter of the step in the names of its files and in the keys of the limits.
    fn letter(self) -> &'static str {
        match self {
            Tag::B => "b",
            Tag::A => "a",
            Tag::D => "d",
            Tag::Replay => "r",
            Tag::Model => "m",
        }
    }
}

/// The `power.report` steps that follow the default run of the flow, in flow order: (b), (a) and
/// (d) of every program, then the replay of every program, then the replay without counts of every
/// program (a second `power.replay` and `power.report`: the replay costs a fraction of a second).
pub(super) fn order(n: usize) -> Vec<(Tag, usize)> {
    let mut v: Vec<(Tag, usize)> = (0..n)
        .flat_map(|i| [(Tag::B, i), (Tag::A, i), (Tag::D, i)])
        .collect();
    v.extend((0..n).map(|i| (Tag::Replay, i)));
    v.extend((0..n).map(|i| (Tag::Model, i)));
    v
}

/// The index of a step among the `power.report` outputs of the flow (the default run is 0).
///
/// # Errors
/// A step that the order does not have.
pub(super) fn step_index(tag: Tag, i: usize, n: usize) -> Result<usize> {
    order(n)
        .iter()
        .position(|&x| x == (tag, i))
        .map(|p| p + 1)
        .with_context(|| format!("no power step {tag:?} of program {i} among {n}"))
}

/// The flow of the power runs: the flow of `--power` and the steps of the programs, in the order
/// of [`order`].
#[allow(
    clippy::many_single_char_names,
    reason = "a is an analysis, p a program, l a letter, t a step table, q its parameters"
)]
fn flow_steps(an: &[Analysis], progs: &[Program]) -> Result<String> {
    let knobs = power_knobs;
    let report = |path: String, nets: String, acts: Option<&[(String, f64, f64)]>| {
        let mut t = toml::Table::new();
        t.insert("path".into(), path.into());
        t.insert("command".into(), "power.report".into());
        let mut p = toml::Table::new();
        p.insert("per_instance".into(), false.into());
        p.insert("nets_out".into(), nets.into());
        if let Some(a) = acts {
            p.insert("activity".into(), activity_list(a));
        }
        t.insert("params".into(), toml::Value::Table(p));
        knobs(&mut t);
        toml::Value::Table(t)
    };
    let mut steps = Vec::new();
    for (tag, i) in order(an.len()) {
        let (a, p) = (&an[i], &progs[i]);
        let l = tag.letter();
        let nets = format!("out/nets_{l}{i}.tsv");
        match tag {
            Tag::B => steps.push(report(format!("power_b_{}", a.name), nets, Some(&a.b_acts))),
            Tag::A => steps.push(report(format!("power_a_{}", a.name), nets, Some(&a.a_acts))),
            Tag::D => steps.push(report(format!("power_d_{}", a.name), nets, Some(&a.d_acts))),
            Tag::Replay | Tag::Model => {
                let counts = tag == Tag::Replay;
                let kind = if counts { "replay" } else { "model" };
                let mut t = toml::Table::new();
                t.insert("path".into(), format!("{kind}_{}", a.name).into());
                t.insert("command".into(), "power.replay".into());
                let mut q = toml::Table::new();
                q.insert("waveform".into(), p.rtl_fst.display().to_string().into());
                q.insert("scope".into(), SCOPE.into());
                q.insert("clock".into(), CLOCK.into());
                q.insert("begin".into(), i64::try_from(a.begin)?.into());
                if !counts {
                    q.insert("cell_counts".into(), false.into());
                }
                t.insert("params".into(), toml::Value::Table(q));
                steps.push(toml::Value::Table(t));
                steps.push(report(format!("power_{kind}_{}", a.name), nets, None));
            }
        }
    }
    let mut doc = toml::Table::new();
    doc.insert("step".into(), toml::Value::Array(steps));
    toml::to_string(&doc).context("cannot write the steps of the flow")
}

/// The limits of the run: `[[replay]]` of the reference file.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Limits {
    name: String,
    /// Exact counts (`count/...`) and values with a band (every other key): see
    /// [`check_limits`].
    measured: BTreeMap<String, f64>,
}

#[derive(Debug, Deserialize)]
struct LimitsFile {
    #[serde(default)]
    replay: Vec<Limits>,
}

/// The band of a value that is no count and no power: relative, with a floor for values near 0.
/// The run is deterministic (the same traces and the same code give the same bytes), so the band
/// covers only the digits a tool prints, not a change of the value.
const BAND: f64 = 1e-3;
const FLOOR: f64 = 1e-6;

/// The band of a power error, absolute in units of the power of the replay: the key is
/// `(variant - replay) / replay`, so 0.001 is 0.1 % of the replayed power of the group and part.
/// A change of 1 % of the power of a group fails.
const POWER_BAND: f64 = 1e-3;

/// The band of a `counts/` entry, absolute: these values are measured, not limits. They are the
/// difference of two power readings on the same exact activity, held to the nine digits that the
/// file keeps, so any change of the counts or of the model moves them.
const COUNTS_BAND: f64 = 1e-8;

/// The tolerance of the entry `m` of the key `k`.
fn tolerance(k: &str, m: f64) -> f64 {
    if k.starts_with("count/") {
        0.0
    } else if k.starts_with("power/") {
        POWER_BAND
    } else if k.starts_with("counts/") {
        COUNTS_BAND
    } else {
        (BAND * m.abs()).max(FLOOR)
    }
}

/// The values of `measured` that differ from their entry: a count exactly, a power error by
/// [`POWER_BAND`], every other value by `|v - m| <= max(BAND |m|, FLOOR)`; a value with no entry,
/// an entry with no value, an entry or a value that is not a finite number.
pub(super) fn check_limits(
    measured: &BTreeMap<String, f64>,
    limits: &BTreeMap<String, f64>,
) -> Vec<String> {
    let mut bad = Vec::new();
    for (k, v) in measured {
        let Some(m) = limits.get(k) else {
            bad.push(format!("{k}: measured {v} has no entry"));
            continue;
        };
        if !m.is_finite() {
            bad.push(format!("{k}: the entry {m} is not a finite number"));
            continue;
        }
        let tol = tolerance(k, *m);
        if !v.is_finite() || (v - m).abs() > tol {
            bad.push(format!(
                "{k}: {v:+.5} is outside {m:+.5} +- {tol:.5} on the {} side",
                if v < m { "low" } else { "high" }
            ));
        }
    }
    for k in limits.keys() {
        if !measured.contains_key(k) {
            bad.push(format!("{k}: an entry that the run did not measure"));
        }
    }
    bad
}

/// The relative tolerance of the density of a given net, and the absolute one of its probability:
/// `power.report` takes the value as it is, so a given net must equal the replayed value up to the
/// digits of the file it prints.
const GIVEN_DENSITY: f64 = 1e-6;
const GIVEN_PROB: f64 = 1e-9;

/// The given nets (`given`) whose value in `cmp` is not the replayed one, or that have no value.
pub(super) fn given_mismatch(
    an: &Analysis,
    cmp: &Cmp,
    given: &dyn Fn(&NetRec) -> bool,
) -> Vec<String> {
    let mut bad = Vec::new();
    for (n, e) in an.nets.iter().zip(&cmp.est) {
        if !given(n) {
            continue;
        }
        match e {
            None => bad.push(format!("{}: no value in power.report", n.name)),
            Some((d, p)) => {
                if (d - n.d).abs() > GIVEN_DENSITY * n.d.max(1e-12) || (p - n.p).abs() > GIVEN_PROB
                {
                    bad.push(format!(
                        "{}: density {d} and probability {p}, replayed {} and {}",
                        n.name, n.d, n.p
                    ));
                }
            }
        }
    }
    bad
}

/// The nets whose inputs are all given and whose value of (a) is not the one-step value. The
/// cell of such a net has exact inputs in (a), so both are the same formula on the same numbers.
pub(super) fn step_mismatch(an: &Analysis, a: &Cmp) -> Vec<String> {
    let mut bad = Vec::new();
    for (n, e) in an.nets.iter().zip(&a.est) {
        let (true, Step::Value(sp, sd), Some((d, p))) = (n.inputs_given, n.step, *e) else {
            continue;
        };
        if (d - sd).abs() > GIVEN_DENSITY * sd.max(1e-12) || (p - sp).abs() > GIVEN_PROB {
            bad.push(format!(
                "{}: (a) has density {d} and probability {p}, the one-step value is {sd} and {sp}",
                n.name
            ));
        }
    }
    bad
}

/// The positions at which two replays count differently.
pub(super) fn count_diff(a: &[Option<NetCount>], b: &[Option<NetCount>]) -> Vec<usize> {
    let n = a.len().max(b.len());
    (0..n)
        .filter(|&i| a.get(i).copied().flatten() != b.get(i).copied().flatten())
        .collect()
}

/// Checks that the VCD files hold what the FST files hold: the gate-level VCD against the RTL VCD
/// by the exact check, and the replay of the RTL VCD against that of the FST, net by net (the
/// toggles, the cycles at 1 and the last value), over the same window. The exact check of the FST
/// files and these two make the four files one trace.
///
/// # Errors
/// Any difference.
pub(super) fn vcd_check(
    snap: &sc_db::Snapshot,
    nl: &Netlist<'_>,
    p: &Program,
    a: &Analysis,
) -> Result<String> {
    let exact = super::rtl_exact::exact_check(snap, &p.rtl_vcd, &p.gate_vcd)
        .with_context(|| format!("the VCD files of {} against each other", a.name))?;
    let (begin, rep) = replay_of(nl, &p.rtl_vcd)?;
    if (begin, rep.first_edge, rep.last_edge, rep.cycles)
        != (a.begin, a.first_edge, a.last_edge, a.cycles)
    {
        bail!(
            "{}: the replay of the VCD has the window {begin}, {} to {}, {} cycles; the FST has \
             {}, {} to {}, {} cycles",
            a.name,
            rep.first_edge,
            rep.last_edge,
            rep.cycles,
            a.begin,
            a.first_edge,
            a.last_edge,
            a.cycles
        );
    }
    let counts: Vec<Option<NetCount>> = (0..nl.nets.len()).map(|n| rep.net(n)).collect();
    let diff = count_diff(&counts, &a.counts);
    if !diff.is_empty() {
        bail!(
            "{}: the replay of the VCD counts differently from the FST on {} nets, first: {}",
            a.name,
            diff.len(),
            diff.iter()
                .take(3)
                .map(|&i| nl.net_name(i))
                .collect::<Vec<_>>()
                .join(", ")
        );
    }
    Ok(format!(
        "  VCD against FST: the replay of the RTL VCD equals the replay of the RTL FST on all {} \
         simulated nets and the window ({} cycles from {} to {}); the gate-level VCD against the \
         RTL VCD, by the exact check:\n{}",
        counts.iter().flatten().count(),
        a.cycles,
        a.first_edge,
        a.last_edge,
        exact.lines().fold(String::new(), |mut s, l| {
            let _ = writeln!(s, "    {l}");
            s
        })
    ))
}

/// The first names of `v`, joined.
fn first(v: &[String]) -> String {
    v.iter().take(3).cloned().collect::<Vec<_>>().join("; ")
}

/// Puts the counts of a stat (`count/<base>/...`) and, with `full`, its quantiles into `m`.
#[allow(
    clippy::cast_precision_loss,
    reason = "counts of nets are far below 2^52"
)]
pub(super) fn put(m: &mut BTreeMap<String, f64>, base: &str, s: &Stat, full: bool) {
    for (k, v) in [
        ("nets", s.n),
        ("within_10", s.within10),
        ("within_2x", s.within2x),
        ("idle_b", s.both_idle),
        ("idle_r", s.replay_idle),
        ("idle_e", s.ours_idle),
    ] {
        m.insert(format!("count/{base}/{k}"), v as f64);
    }
    if !s.ratios.is_empty() {
        m.insert(format!("{base}/ratio_p50"), s.ratio(0.5));
    }
    if full {
        m.insert(
            format!("count/{base}/over_one_per_cycle"),
            s.over_bound as f64,
        );
        m.insert(format!("{base}/ratio_p90"), s.ratio(0.9));
        m.insert(format!("{base}/dp_abs_p90"), s.dp_abs(0.9));
        m.insert(format!("{base}/werr"), s.werr());
    }
}

/// The flop outputs of `an` by the class of their flop: the stats of `cmp` against the replay.
pub(super) fn flop_rows(an: &Analysis, cmp: &Cmp) -> Vec<(FlopClass, Stat)> {
    let mut rows: Vec<(FlopClass, Stat)> = FlopClass::ALL
        .iter()
        .map(|&c| (c, Stat::default()))
        .collect();
    for (n, e) in an.nets.iter().zip(&cmp.est) {
        let (Some(c), Some(o)) = (n.flop, *e) else {
            continue;
        };
        if let Some(r) = rows.iter_mut().find(|r| r.0 == c) {
            r.1.add((n.d, n.p), o);
        }
    }
    rows
}

/// The one-step report of a program: by level, by module group and by cell type, with the sums.
/// Fills `measured`; the nets without a one-step value are counted by reason.
#[allow(
    clippy::cast_precision_loss,
    reason = "counts of nets are far below 2^52"
)]
fn report_steps(an: &Analysis, a: &Cmp, measured: &mut BTreeMap<String, f64>, report: &mut String) {
    let name = &an.name;
    let level_names = bucket_names(By::Level);
    let by_level = rtl_step::rows(an, a, &|n| {
        bucket_by(n, By::Level).map(|i| format!("{i:02} {}", level_names[i]))
    });
    let by_group = rtl_step::rows(an, a, &|n| Some(n.group.clone()));
    let by_cell = rtl_step::rows(an, a, &|n| {
        n.cell
            .as_deref()
            .map(|c| c.trim_start_matches("sky130_fd_sc_hd__").to_owned())
    });
    let total = rtl_step::rows(an, a, &|_| Some("derived".to_owned()));
    let strip = |k: &str| k.get(3..).unwrap_or(k).to_owned();
    let level_rows: Vec<(String, &rtl_step::Row)> =
        by_level.iter().map(|(k, r)| (strip(k), r)).collect();
    let group_rows = sorted_rows(&by_group);
    let cell_rows = sorted_rows(&by_cell);
    let total_rows: Vec<(String, &rtl_step::Row)> =
        total.iter().map(|(k, r)| (k.clone(), r)).collect();
    report.push_str(&rtl_step::render(
        "derived nets by the most cells from a given net (level)",
        &level_rows,
    ));
    report.push_str(&rtl_step::render(
        "derived nets by module group, largest excess of (a) first",
        &group_rows,
    ));
    report.push_str(&rtl_step::render(
        "derived nets by cell type, largest excess of (a) first (the first 25)",
        &cell_rows.iter().take(25).cloned().collect::<Vec<_>>(),
    ));
    report.push_str(&rtl_step::render("all derived nets", &total_rows));
    // The nets without a one-step value.
    for sk in Skip::ALL {
        let nets: Vec<&NetRec> = an
            .nets
            .iter()
            .filter(|n| n.step == Step::Skip(sk))
            .collect();
        measured.insert(
            format!("count/{name}/step/skip/{}", sk.name()),
            nets.len() as f64,
        );
        if !nets.is_empty() {
            let _ = writeln!(
                report,
                "    derived nets with no one-step value, {}: {}; first: {}",
                sk.name(),
                nets.len(),
                nets.iter()
                    .take(3)
                    .map(|n| n.name.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            );
        }
    }
    for (prefix, m, only_big) in [
        ("level", &by_level, false),
        ("group", &by_group, false),
        ("cell", &by_cell, true),
    ] {
        for (k, r) in m {
            if only_big && r.step.n < CELL_MIN {
                continue;
            }
            let row = if prefix == "level" {
                strip(k)
            } else {
                k.clone()
            };
            let base = format!("{name}/step/{prefix} {row}");
            put(measured, &format!("{base}/one_step"), &r.step, false);
            put(measured, &format!("{base}/a"), &r.a, false);
            measured.insert(format!("{base}/replay_sum"), r.step.rep_sum);
            measured.insert(format!("{base}/one_step_sum"), r.step.est_sum);
            measured.insert(format!("{base}/a_sum"), r.a.est_sum);
        }
    }
    for (k, r) in &total {
        let base = format!("{name}/step/{k}");
        put(measured, &format!("{base}/one_step"), &r.step, true);
        put(measured, &format!("{base}/a"), &r.a, true);
        measured.insert(format!("{base}/replay_sum"), r.step.rep_sum);
        measured.insert(format!("{base}/one_step_sum"), r.step.est_sum);
        measured.insert(format!("{base}/a_sum"), r.a.est_sum);
    }
}

/// The rows by the excess of (a) over the replay (the sum of the density), largest first.
fn sorted_rows(m: &BTreeMap<String, rtl_step::Row>) -> Vec<(String, &rtl_step::Row)> {
    let excess = |r: &rtl_step::Row| r.a.est_sum - r.a.rep_sum;
    let mut v: Vec<(String, &rtl_step::Row)> = m.iter().map(|(k, r)| (k.clone(), r)).collect();
    v.sort_by(|x, y| excess(y.1).total_cmp(&excess(x.1)).then(x.0.cmp(&y.0)));
    v
}

/// The cell types with fewer one-step nets than this are in the report and not in the limits.
const CELL_MIN: u64 = 100;

/// Runs the power flow on the replays of `progs`, compares, runs `OpenSTA` and checks the limits.
///
/// # Errors
/// A failed tool, a value that `power.report` did not take, a difference beyond the limits.
#[allow(
    clippy::too_many_lines,
    clippy::cast_precision_loss,
    clippy::many_single_char_names,
    reason = "one report: the replays, the flow, the tables, the checks; l is the limits, a an \
              analysis, p a program, b, w a count and a share"
)]
pub(super) fn run(t: &Tools, work: &Path, snap: &sc_db::Snapshot, progs: &[Program]) -> Result<()> {
    let limits: LimitsFile = toml::from_str(
        &std::fs::read_to_string(t.root.join(LIMITS))
            .with_context(|| format!("cannot read {LIMITS}"))?,
    )
    .with_context(|| format!("bad {LIMITS}"))?;
    let l = limits
        .replay
        .iter()
        .find(|l| l.name == DESIGN)
        .with_context(|| format!("no [[replay]] entry for {DESIGN} in {LIMITS}"))?;
    let nl = Netlist::new(&snap.design).map_err(|d| anyhow::anyhow!("{}", d.message))?;
    let an: Vec<Analysis> = progs
        .iter()
        .map(|p| analyse(&nl, p))
        .collect::<Result<_>>()?;
    let mut report = String::new();
    for (a, p) in an.iter().zip(progs) {
        let _ = writeln!(report, "checks of the traces of {}:", a.name);
        report.push_str(&vcd_check(snap, &nl, p, a)?);
    }
    let (wd, plain) = setup_in(
        t,
        work.join("power"),
        &[DESIGN.to_owned()],
        "--rtl-trace",
        |w, _| {
            let base = std::fs::read_to_string(t.root.join(super::extracted::FLOW))
                .context("cannot read the flow of the extracted run")?;
            let path = w.join("flow.toml");
            std::fs::write(&path, format!("{base}\n{}", flow_steps(&an, progs)?))?;
            Ok(path)
        },
    )?;
    let run_dir = wd.join("run");
    let n = progs.len();
    let default_nets = read_nets(&wd.join("out/nets.tsv"))?;
    let default_power = ours_in(&run_dir, 0)?;
    let mut measured: BTreeMap<String, f64> = BTreeMap::new();
    let mut fail: Vec<String> = Vec::new();
    let mut sta_in = Vec::new();
    for (i, a) in an.iter().enumerate() {
        let nets_of = |tag: Tag| read_nets(&wd.join(format!("out/nets_{}{i}.tsv", tag.letter())));
        let power_of = |tag: Tag| ours_in(&run_dir, step_index(tag, i, n)?);
        let (nb, na, nd, nr) = (
            nets_of(Tag::B)?,
            nets_of(Tag::A)?,
            nets_of(Tag::D)?,
            nets_of(Tag::Replay)?,
        );
        let (pb, pa, pd, pr, pm) = (
            power_of(Tag::B)?,
            power_of(Tag::A)?,
            power_of(Tag::D)?,
            power_of(Tag::Replay)?,
            power_of(Tag::Model)?,
        );
        let name = &a.name;
        let _ = writeln!(
            report,
            "propagation error of {name}: {} cycles, {} ticks from {} to {} (first edge to last), \
             {} nets, {} simulated by the replay",
            a.cycles,
            a.last_edge - a.first_edge,
            a.first_edge,
            a.last_edge,
            a.all_nets,
            a.nets.len()
        );
        let _ = writeln!(
            report,
            "  nets the replay does not simulate (no replayed value, so not compared):"
        );
        let other_total: u64 = a.other.iter().map(|o| o.1).sum();
        for (c, count, first) in &a.other {
            if *count > 0 {
                let _ = writeln!(
                    report,
                    "    {:<18} {count:>6}  {}; first: {}",
                    c.name(),
                    c.about(),
                    first.join(", ")
                );
            }
        }
        if other_total == 0 {
            let _ = writeln!(report, "    none");
        }
        let map_of = |nets: &super::power::Nets| {
            let m = nets.acts.clone();
            move |s: &str| m.get(s).copied()
        };
        // Self checks: the replay step of the flow equals the replay computed here.
        let get_r = map_of(&nr);
        let cr = lookup(a, &get_r);
        let differ = given_mismatch(a, &cr, &|_| true);
        let _ = writeln!(
            report,
            "  replay step of the flow against the replay of this run: {} nets compared, {} not in \
             power.report, {} differ",
            cr.est.iter().flatten().count(),
            cr.missing.len(),
            differ.len()
        );
        if !differ.is_empty() {
            fail.push(format!(
                "{name}: power.replay and the replay of the bench differ on {} nets, first: {}",
                differ.len(),
                first(&differ)
            ));
        }
        measured.insert(format!("count/{name}/nets/simulated"), a.nets.len() as f64);
        measured.insert(format!("count/{name}/nets/other"), other_total as f64);
        let mut cmp_a: Option<Cmp> = None;
        let mut cmp_b: Option<Cmp> = None;
        for (variant, tag, nets, power) in [("a", Tag::A, &na, &pa), ("b", Tag::B, &nb, &pb)] {
            let get = map_of(nets);
            let cmp = lookup(a, &get);
            let tab = table(a, &cmp, By::Nearest);
            let lev = table(a, &cmp, By::Level);
            let what = if variant == "a" {
                "(a) registers and ports given"
            } else {
                "(b) ports given"
            };
            let _ = writeln!(
                report,
                "  {what}: {} nets compared, {} with no value in power.report",
                cmp.est.iter().flatten().count(),
                cmp.missing.len()
            );
            if !cmp.missing.is_empty() {
                fail.push(format!(
                    "{name} ({variant}): {} nets have no value in power.report, first: {}",
                    cmp.missing.len(),
                    first(&cmp.missing)
                ));
            }
            if tab.invalid + lev.invalid > 0 {
                fail.push(format!(
                    "{name} ({variant}): {} nets have no row (a derived net at distance 0)",
                    tab.invalid + lev.invalid
                ));
            }
            report.push_str(&render_table(
                &format!("{what}, grouped by the least cells from a given net"),
                &tab,
                By::Nearest,
            ));
            report.push_str(&render_table(
                &format!("{what}, derived nets grouped by the most cells from a given net"),
                &lev,
                By::Level,
            ));
            report.push_str(&render_worst(a, &cmp));
            // The given nets are the replayed values, in the density and in the probability.
            let given =
                |n: &NetRec| n.role == Role::Port || (tag == Tag::A && n.role == Role::FlopOut);
            let bad = given_mismatch(a, &cmp, &given);
            let _ = writeln!(
                report,
                "  {what}: given nets that did not take the replayed value: {}",
                bad.len()
            );
            if !bad.is_empty() {
                fail.push(format!(
                    "{name} ({variant}): {} given nets did not take the replayed value, first: {}",
                    bad.len(),
                    first(&bad)
                ));
            }
            write_tsv(&wd, name, variant, a, &cmp)?;
            let key = |b: &str| format!("{name}/{variant}/{b}");
            for (i, b) in bucket_names(By::Nearest).iter().enumerate() {
                if tab.buckets[i].n > 0 {
                    put(&mut measured, &key(b), &tab.buckets[i], false);
                }
            }
            for (i, b) in bucket_names(By::Level).iter().enumerate().skip(2) {
                if lev.buckets[i].n > 0 {
                    put(&mut measured, &key(b), &lev.buckets[i], false);
                }
            }
            put(&mut measured, &key("derived"), &tab.derived, true);
            put(&mut measured, &key("all"), &tab.all, true);
            for g in MEASURED_GROUPS {
                for (pi, part) in PARTS.iter().enumerate() {
                    measured.insert(
                        format!("power/{name}/{variant}/{g}/{part}"),
                        rel(power[g][pi], pr[g][pi]),
                    );
                }
            }
            if variant == "a" {
                cmp_a = Some(cmp);
            } else {
                cmp_b = Some(cmp);
            }
        }
        let (Some(cmp_a), Some(cmp_b)) = (cmp_a, cmp_b) else {
            bail!("no estimate of (a) or (b)");
        };
        // The one-step measure, and its self check against (a).
        let bad = step_mismatch(a, &cmp_a);
        let _ = writeln!(
            report,
            "  one-step against (a) on the nets whose inputs are all given: {} differ",
            bad.len()
        );
        if !bad.is_empty() {
            fail.push(format!(
                "{name}: the one-step value differs from (a) on {} nets whose inputs are given, \
                 first: {}",
                bad.len(),
                first(&bad)
            ));
        }
        report_steps(a, &cmp_a, &mut measured, &mut report);
        // Variant (d): the flop outputs are the register rule on the exact inputs.
        let get = map_of(&nd);
        let cmp_d = lookup(a, &get);
        let _ = writeln!(
            report,
            "  (d) every net but the flop outputs given: {} nets compared, {} with no value in \
             power.report",
            cmp_d.est.iter().flatten().count(),
            cmp_d.missing.len()
        );
        if !cmp_d.missing.is_empty() {
            fail.push(format!(
                "{name} (d): {} nets have no value in power.report, first: {}",
                cmp_d.missing.len(),
                first(&cmp_d.missing)
            ));
        }
        let bad = given_mismatch(a, &cmp_d, &|n| n.role != Role::FlopOut);
        let _ = writeln!(
            report,
            "  (d) given nets that did not take the replayed value: {}",
            bad.len()
        );
        if !bad.is_empty() {
            fail.push(format!(
                "{name} (d): {} given nets did not take the replayed value, first: {}",
                bad.len(),
                first(&bad)
            ));
        }
        write_tsv(&wd, name, "d", a, &cmp_d)?;
        let rows_d = flop_rows(a, &cmp_d);
        let rows_b = flop_rows(a, &cmp_b);
        for (v, rows) in [
            ("(d) rule on exact inputs", &rows_d),
            ("(b) ports given", &rows_b),
        ] {
            let r: Vec<(String, &Stat)> = rows
                .iter()
                .map(|(c, s)| (format!("flop {}", c.name()), s))
                .collect();
            report.push_str(&render_rows(&format!("{v}, flop outputs by class"), &r));
        }
        for (variant, rows) in [("d", &rows_d), ("b", &rows_b)] {
            for (c, s) in rows {
                put(
                    &mut measured,
                    &format!("{name}/{variant}/flop {}", c.name()),
                    s,
                    true,
                );
            }
        }
        for g in MEASURED_GROUPS {
            for (pi, part) in PARTS.iter().enumerate() {
                measured.insert(
                    format!("power/{name}/d/{g}/{part}"),
                    rel(pd[g][pi], pr[g][pi]),
                );
            }
        }
        report.push_str(&render_power(
            &format!("power of {name} by group, replay as the reference"),
            ("replay", &pr),
            &[
                ("(a)", &pa),
                ("(b)", &pb),
                ("(d)", &pd),
                ("(c) default", &default_power),
            ],
        ));
        let _ = writeln!(
            report,
            "    the default run (c) has the inputs of the knobs and the same reference value for \
             both programs; sources of its nets: {}",
            sources(&default_nets.source)
        );
        for g in MEASURED_GROUPS {
            for (pi, part) in PARTS.iter().enumerate() {
                measured.insert(
                    format!("power/{name}/c/{g}/{part}"),
                    rel(default_power[g][pi], pr[g][pi]),
                );
            }
        }
        // The replay with the counts of the cells against the replay without them (the model of
        // the power of an instance on the same exact activity): the difference of the two ways
        // to read the leakage states and the internal power groups, per group and part.
        for g in MEASURED_GROUPS {
            for (pi, part) in PARTS.iter().enumerate() {
                measured.insert(
                    format!("counts/{name}/model/{g}/{part}"),
                    rel(pr[g][pi], pm[g][pi]),
                );
            }
        }
        report.push_str(&render_power(
            &format!("power of the replay {name}, with the counts of the cells and with the model"),
            ("model", &pm),
            &[("counts", &pr)],
        ));
        sta_in.push((pr, pa, pb, pm));
    }
    print!("{report}");
    std::fs::write(work.join("propagation-error.txt"), &report)?;
    let sta = super::rtl_sta::run(t, &wd, &plain, &an, progs, &sta_in)?;
    print!("{}", sta.report);
    std::fs::write(work.join("opensta.txt"), &sta.report)?;
    measured.extend(sta.measured);
    fail.extend(sta.failures);
    // The limits are not checked under a knob (the values change with it); every other check is.
    if t.set.is_empty() {
        let bad = check_limits(&measured, &l.measured);
        if !bad.is_empty() {
            println!("  measured values, as entries:\n  [replay.measured]");
            for (k, v) in &measured {
                if k.starts_with("count/") {
                    println!("  \"{k}\" = {v}");
                } else {
                    println!("  \"{k}\" = {v:.9}");
                }
            }
        }
        fail.extend(bad);
    } else {
        println!("  limits not checked: knobs set ({})", t.set.join(", "));
    }
    for b in &fail {
        println!("  FAIL {b}");
    }
    if !fail.is_empty() {
        bail!(
            "the propagation error failed {} checks (see the lines above)",
            fail.len()
        );
    }
    Ok(())
}

/// The nets by activity source, as text.
fn sources(m: &BTreeMap<String, String>) -> String {
    let mut c: BTreeMap<&str, u64> = BTreeMap::new();
    for s in m.values() {
        *c.entry(s.as_str()).or_default() += 1;
    }
    format!("{c:?}")
}

/// Writes the per-net values of one variant: `<program>/prop_<variant>.tsv`.
fn write_tsv(wd: &Path, name: &str, variant: &str, a: &Analysis, cmp: &Cmp) -> Result<()> {
    let mut out = String::from(
        "net\trole\tdepth\tlevel\tgroup\tcell\treplay_density\treplay_prob\test_density\t\
         est_prob\tstep_density\tstep_prob\n",
    );
    let num = |x: Option<u32>| x.map_or("-".to_owned(), |d| d.to_string());
    for (n, e) in a.nets.iter().zip(&cmp.est) {
        let (d, p) = e.unwrap_or((f64::NAN, f64::NAN));
        let (sd, sp) = match n.step {
            Step::Value(p, d) => (format!("{d:e}"), format!("{p}")),
            Step::Given | Step::Skip(_) => ("-".to_owned(), "-".to_owned()),
        };
        let _ = writeln!(
            out,
            "{}\t{:?}\t{}\t{}\t{}\t{}\t{:e}\t{}\t{d:e}\t{p}\t{sd}\t{sp}",
            n.name,
            n.role,
            num(n.depth),
            num(n.level),
            n.group,
            n.cell.as_deref().unwrap_or("-"),
            n.d,
            n.p
        );
    }
    let dir = wd.parent().context("no work folder")?.join(name);
    std::fs::write(dir.join(format!("prop_{variant}.tsv")), out)?;
    Ok(())
}

/// A derived net for the tests of this module and of `rtl_sta`.
#[cfg(test)]
pub(super) fn test_net(name: &str, d: f64) -> NetRec {
    NetRec {
        name: name.to_owned(),
        role: Role::Derived,
        depth: Some(1),
        level: Some(1),
        d,
        p: 0.5,
        driver: None,
        cell: None,
        group: "top level".to_owned(),
        step: Step::Given,
        inputs_given: false,
        flop: None,
    }
}

/// An analysis of `nets` for the tests of this module and of `rtl_sta`.
#[cfg(test)]
pub(super) fn test_analysis(nets: Vec<NetRec>) -> Analysis {
    Analysis {
        name: "p".into(),
        begin: 0,
        first_edge: 0,
        last_edge: 0,
        cycles: 0,
        ns: 1.0,
        nets,
        other: Vec::new(),
        all_nets: 2,
        period_ns: 10.0,
        tick_fs: 1000,
        other_nets: HashMap::new(),
        ports: Vec::new(),
        flops: std::collections::HashSet::new(),
        a_acts: Vec::new(),
        b_acts: Vec::new(),
        d_acts: Vec::new(),
        counts: Vec::new(),
        unconnected_outputs: 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn depth_is_the_least_number_of_cells() {
        // net 0 -> cell 0 -> net 1 -> cell 1 -> net 2; net 0 -> cell 2 -> net 2 (shorter);
        // net 3 is read by cell 1 only and has no source.
        let readers = vec![vec![0, 2], vec![1], vec![], vec![1]];
        let outs = vec![vec![1], vec![2], vec![2]];
        let d = depths(4, &readers, &outs, &[0]);
        assert_eq!(d, [Some(0), Some(1), Some(1), None]);
        let d = depths(4, &readers, &outs, &[0, 3]);
        assert_eq!(d, [Some(0), Some(1), Some(1), Some(0)]);
    }

    #[test]
    fn depth_of_a_chain_and_a_source_read_twice() {
        let readers = vec![vec![0], vec![1], vec![]];
        let outs = vec![vec![1], vec![2]];
        assert_eq!(
            depths(3, &readers, &outs, &[0, 0]),
            [Some(0), Some(1), Some(2)]
        );
    }

    #[test]
    fn buckets_split_by_role_and_depth() {
        use Role::{Derived, FlopOut, Port};
        assert_eq!(bucket(Port, Some(0)), Some(0));
        assert_eq!(bucket(FlopOut, Some(0)), Some(1));
        assert_eq!(bucket(Derived, Some(1)), Some(2));
        assert_eq!(bucket(Derived, Some(4)), Some(5));
        assert_eq!(bucket(Derived, Some(5)), Some(6));
        assert_eq!(bucket(Derived, Some(8)), Some(6));
        assert_eq!(bucket(Derived, Some(9)), Some(7));
        assert_eq!(bucket(Derived, Some(16)), Some(7));
        assert_eq!(bucket(Derived, Some(17)), Some(8));
        assert_eq!(bucket(Derived, None), Some(9));
        // a derived net at distance 0 has no row: it is an error, not a constant
        assert_eq!(bucket(Derived, Some(0)), None);
    }

    #[test]
    fn a_net_after_a_loop_has_its_own_level_row_and_a_constant_has_none() {
        let mut n = rec("a", Some(3), 1.0);
        n.level = None;
        assert_eq!(bucket_by(&n, By::Level), Some(10));
        assert_eq!(bucket_by(&n, By::Nearest), Some(4));
        n.depth = None;
        assert_eq!(bucket_by(&n, By::Level), Some(9));
        n.depth = Some(1);
        n.level = Some(0);
        assert_eq!(bucket_by(&n, By::Level), None);
        assert_eq!(bucket_names(By::Level)[2], "level 1");
        assert_eq!(bucket_names(By::Nearest)[2], "depth 1");
        assert_eq!(bucket_names(By::Level)[10], "in or after a loop");
    }

    #[test]
    fn stat_counts_each_case() {
        let mut s = Stat::default();
        s.add((1.0, 0.5), (1.05, 0.4)); // within 10 %
        s.add((1.0, 0.5), (1.5, 0.5)); // within 2x only
        s.add((1.0, 0.5), (3.0, 0.5)); // outside
        s.add((1.0, 0.5), (0.4, 0.5)); // below half
        s.add((0.0, 0.0), (0.0, 0.0)); // both idle
        s.add((0.0, 0.0), (0.2, 0.1)); // replay idle
        s.add((0.3, 0.1), (0.0, 0.0)); // estimate idle
        assert_eq!(s.n, 7);
        assert_eq!((s.within10, s.within2x), (2, 3));
        assert_eq!((s.both_idle, s.replay_idle, s.ours_idle), (1, 1, 1));
        assert_eq!(s.ratios, [1.05, 1.5, 3.0, 0.4]);
        assert!((s.dp_abs(1.0) - 0.1).abs() < 1e-12);
    }

    #[test]
    fn a_net_on_the_edge_of_the_band_is_within() {
        let mut s = Stat::default();
        s.add((1.0, 0.0), (2.0, 0.0));
        s.add((1.0, 0.0), (0.5, 0.0));
        s.add((1.0, 0.0), (2.0001, 0.0));
        assert_eq!(s.within2x, 2);
    }

    fn map(v: &[(&str, f64)]) -> BTreeMap<String, f64> {
        v.iter().map(|(k, x)| ((*k).to_owned(), *x)).collect()
    }

    #[test]
    fn limits_are_exact_for_counts_and_banded_for_values() {
        let lim = map(&[("count/n", 10.0), ("x", 1.0), ("y", 0.0)]);
        let ok = map(&[("count/n", 10.0), ("x", 1.0005), ("y", 5e-7)]);
        assert_eq!(check_limits(&ok, &lim), Vec::<String>::new());
        let bad = map(&[("count/n", 11.0), ("x", 1.002), ("z", 1.0)]);
        let b = check_limits(&bad, &lim);
        assert_eq!(b.len(), 4, "{b:?}");
        assert!(b[0].starts_with("count/n: +11.00000 is outside"));
        assert!(b.iter().any(|m| m.starts_with("x: ") && m.contains("high")));
        assert!(b.iter().any(|m| m == "z: measured 1 has no entry"));
        assert!(
            b.iter()
                .any(|m| m == "y: an entry that the run did not measure")
        );
    }

    #[test]
    fn a_change_of_one_percent_of_the_power_of_a_group_fails() {
        // the key is the error against the replay: +3.83 is 383 % of the replayed power.
        let k = "power/loop_mem/a/combinational/switching";
        let lim = map(&[(k, 3.83)]);
        assert_eq!(check_limits(&map(&[(k, 3.83)]), &lim), Vec::<String>::new());
        assert_eq!(
            check_limits(&map(&[(k, 3.8305)]), &lim),
            Vec::<String>::new()
        );
        // 1 % of the replayed power is 0.01 in this unit
        let b = check_limits(&map(&[(k, 3.84)]), &lim);
        assert_eq!(b.len(), 1, "{b:?}");
        assert!(b[0].contains("high"));
        assert_eq!(check_limits(&map(&[(k, 3.82)]), &lim).len(), 1);
        // a small error is held to the same absolute band, not to a relative one of itself
        let k = "power/loop_mem/sta_gate/total/total";
        let lim = map(&[(k, 0.0001)]);
        assert_eq!(check_limits(&map(&[(k, 0.0121)]), &lim).len(), 1);
    }

    #[test]
    fn a_counts_entry_is_held_to_the_digits_of_the_file() {
        let k = "counts/loop_mem/sta_gate/total/leakage";
        let lim = map(&[(k, -0.002_366_123)]);
        assert_eq!(
            check_limits(&map(&[(k, -0.002_366_123)]), &lim),
            Vec::<String>::new()
        );
        assert_eq!(
            check_limits(&map(&[(k, -0.002_366_123 + 5e-9)]), &lim),
            Vec::<String>::new()
        );
        // 1e-6 of the replayed power is inside the band of a power error and outside this one
        let bad = check_limits(&map(&[(k, -0.002_366_123 + 1e-6)]), &lim);
        assert_eq!(bad.len(), 1, "{bad:?}");
        assert!(bad[0].contains(k) && bad[0].contains("high"), "{bad:?}");
    }

    #[test]
    fn a_limit_or_a_value_that_is_not_a_number_fails() {
        let k = "loop_mem/a/derived/ratio_p50";
        let lim = map(&[(k, f64::NAN)]);
        let b = check_limits(&map(&[(k, 1.0)]), &lim);
        assert_eq!(b.len(), 1, "{b:?}");
        assert!(b[0].contains("not a finite number"));
        let b = check_limits(&map(&[(k, f64::NAN)]), &map(&[(k, 1.0)]));
        assert_eq!(b.len(), 1, "{b:?}");
        let b = check_limits(&map(&[(k, f64::INFINITY)]), &map(&[(k, f64::INFINITY)]));
        assert_eq!(b.len(), 1, "{b:?}");
    }

    #[test]
    fn counts_of_the_shares_are_exact() {
        let k = "count/loop_mem/a/derived/within_10";
        assert_eq!(
            check_limits(&map(&[(k, 3971.0)]), &map(&[(k, 3971.0)])),
            Vec::<String>::new()
        );
        assert_eq!(
            check_limits(&map(&[(k, 3972.0)]), &map(&[(k, 3971.0)])).len(),
            1
        );
    }

    #[test]
    fn level_is_the_most_cells_and_a_loop_has_none() {
        // net 0 (given) -> cell 0 -> net 1 -> cell 1 -> net 2; net 0 -> cell 2 -> net 2.
        let readers = vec![vec![0, 2], vec![1], vec![], vec![]];
        let ins = vec![vec![0], vec![1], vec![0]];
        let outs = vec![vec![1], vec![2], vec![2]];
        let given = [true, false, false, false];
        let l = levels(4, &readers, &ins, &outs, &given);
        assert_eq!(l, [Some(0), Some(1), Some(2), None]);
        // a loop: cell 0 reads net 1 that cell 1 drives, cell 1 reads net 0 that cell 0 drives.
        let readers = vec![vec![1], vec![0]];
        let ins = vec![vec![1], vec![0]];
        let outs = vec![vec![0], vec![1]];
        assert_eq!(
            levels(2, &readers, &ins, &outs, &[false, false]),
            [None, None]
        );
    }

    #[test]
    fn a_cell_with_no_input_has_no_level() {
        // a tie cell (cell 0, no input) drives net 0, read by cell 1 with the given net 1.
        let readers = vec![vec![1], vec![1], vec![]];
        let ins = vec![vec![], vec![0, 1]];
        let outs = vec![vec![0], vec![2]];
        let l = levels(3, &readers, &ins, &outs, &[false, true, false]);
        assert_eq!(l, [None, Some(0), Some(1)]);
    }

    fn rec(name: &str, depth: Option<u32>, d: f64) -> NetRec {
        let mut n = test_net(name, d);
        n.depth = depth;
        n.level = depth;
        n
    }

    fn analysis(nets: Vec<NetRec>) -> Analysis {
        test_analysis(nets)
    }

    #[test]
    fn lookup_names_the_missing_nets() {
        let an = analysis(vec![rec("a", Some(1), 1.0), rec("b", Some(1), 1.0)]);
        let c = lookup(&an, &|n| (n == "a").then_some((2.0, 0.5)));
        assert_eq!(c.missing, ["b"]);
        let t = table(&an, &c, By::Nearest);
        assert_eq!(t.all.n, 1);
        assert_eq!(t.buckets[2].ratios, [2.0]);
    }

    #[test]
    fn nets_above_one_toggle_per_cycle_are_counted() {
        // the period is 10 ns: one toggle per cycle is 0.1 per ns.
        let an = analysis(vec![
            rec("a", Some(1), 0.05),
            rec("b", Some(2), 0.05),
            rec("c", Some(2), 0.05),
        ]);
        let c = lookup(&an, &|n| match n {
            "a" => Some((0.1, 0.5)),
            "b" => Some((0.11, 0.5)),
            _ => Some((3.0, 0.5)),
        });
        let t = table(&an, &c, By::Nearest);
        assert_eq!(
            t.buckets[2].over_bound, 0,
            "exactly one per cycle is allowed"
        );
        assert_eq!(t.buckets[3].over_bound, 2);
        assert_eq!(t.derived.over_bound, 2);
    }

    #[test]
    fn the_level_table_groups_by_level_and_the_nearest_table_by_depth() {
        let mut n = rec("a", Some(1), 1.0);
        n.level = Some(9);
        let an = analysis(vec![n]);
        let c = lookup(&an, &|_| Some((1.0, 0.5)));
        assert_eq!(table(&an, &c, By::Nearest).buckets[2].n, 1);
        assert_eq!(table(&an, &c, By::Level).buckets[7].n, 1);
    }

    fn given_net(name: &str, role: Role, d: f64, p: f64) -> NetRec {
        let mut n = rec(name, Some(0), d);
        n.role = role;
        n.p = p;
        n
    }

    #[test]
    fn a_given_net_must_take_its_replayed_density_and_probability() {
        let an = analysis(vec![
            given_net("port", Role::Port, 0.2, 0.5),
            given_net("q0", Role::FlopOut, 0.1, 0.25),
            given_net("q1", Role::FlopOut, 0.1, 0.25),
            given_net("q2", Role::FlopOut, 0.1, 0.25),
            given_net("q3", Role::FlopOut, 0.1, 0.25),
            rec("derived", Some(1), 0.3),
        ]);
        let given = |n: &NetRec| n.role != Role::Derived;
        let exact = |n: &str| match n {
            "port" => Some((0.2, 0.5)),
            "derived" => Some((9.0, 0.9)),
            _ => Some((0.1, 0.25)),
        };
        // a derived net may differ; the given nets are exact
        assert_eq!(
            given_mismatch(&an, &lookup(&an, &exact), &given),
            Vec::<String>::new()
        );
        // one flop output 5 % off in density, inside the old 10 % band
        let off = |n: &str| {
            if n == "q1" {
                Some((0.105, 0.25))
            } else {
                exact(n)
            }
        };
        let bad = given_mismatch(&an, &lookup(&an, &off), &given);
        assert_eq!(bad.len(), 1, "{bad:?}");
        assert!(bad[0].starts_with("q1: density 0.105"));
        // one probability 0.01 off, the density exact
        let off = |n: &str| {
            if n == "q2" {
                Some((0.1, 0.26))
            } else {
                exact(n)
            }
        };
        let bad = given_mismatch(&an, &lookup(&an, &off), &given);
        assert_eq!(bad.len(), 1, "{bad:?}");
        assert!(bad[0].starts_with("q2: "));
        // a port that lost its value
        let off = |n: &str| if n == "port" { None } else { exact(n) };
        let bad = given_mismatch(&an, &lookup(&an, &off), &given);
        assert_eq!(bad, ["port: no value in power.report"]);
        // the register rule applied to a given flop output: 0.33 of the density
        let off = |n: &str| {
            if n == "q3" {
                Some((0.033, 0.25))
            } else {
                exact(n)
            }
        };
        assert_eq!(given_mismatch(&an, &lookup(&an, &off), &given).len(), 1);
        // the ports alone are given in (b): a flop output may differ there
        let ports = |n: &NetRec| n.role == Role::Port;
        let off = |n: &str| {
            if n == "q3" {
                Some((0.033, 0.25))
            } else {
                exact(n)
            }
        };
        assert_eq!(
            given_mismatch(&an, &lookup(&an, &off), &ports),
            Vec::<String>::new()
        );
    }

    #[test]
    fn the_one_step_value_must_equal_a_when_the_inputs_are_given() {
        let mut ok = rec("n1", Some(1), 0.3);
        ok.inputs_given = true;
        ok.step = Step::Value(0.4, 0.31);
        let mut far = rec("n2", Some(2), 0.3);
        far.step = Step::Value(0.4, 5.0);
        let mut skipped = rec("n3", Some(1), 0.3);
        skipped.inputs_given = true;
        skipped.step = Step::Skip(Skip::Input);
        let an = analysis(vec![ok, far, skipped]);
        // n1 equal, n2 has propagated inputs (differs, not checked), n3 has no one-step value
        let c = lookup(&an, &|_| Some((0.31, 0.4)));
        assert_eq!(step_mismatch(&an, &c), Vec::<String>::new());
        let c = lookup(&an, &|n| Some((if n == "n1" { 0.32 } else { 0.31 }, 0.4)));
        let bad = step_mismatch(&an, &c);
        assert_eq!(bad.len(), 1, "{bad:?}");
        assert!(bad[0].starts_with("n1: (a) has density 0.32"));
    }

    #[test]
    fn two_replays_that_count_one_net_differently_are_named() {
        let c = |t, o| {
            Some(NetCount {
                toggles: t,
                ones: o,
                last: true,
            })
        };
        let a = vec![c(3, 5), None, c(7, 7)];
        assert_eq!(count_diff(&a, &a.clone()), Vec::<usize>::new());
        assert_eq!(count_diff(&a, &[c(3, 5), None, c(7, 8)]), [2]);
        assert_eq!(count_diff(&a, &[c(3, 5), None, c(8, 7)]), [2]);
        let mut last = NetCount {
            toggles: 3,
            ones: 5,
            last: false,
        };
        assert_eq!(count_diff(&a, &[Some(last), None, c(7, 7)]), [0]);
        last.last = true;
        assert_eq!(
            count_diff(&a, &[Some(last), None, c(7, 7)]),
            Vec::<usize>::new()
        );
        // a net that one replay simulates and the other does not
        assert_eq!(count_diff(&a, &[c(3, 5), c(0, 0), c(7, 7)]), [1]);
    }

    #[test]
    fn the_steps_of_the_flow_are_in_the_order_the_indices_say() {
        assert_eq!(
            order(2),
            [
                (Tag::B, 0),
                (Tag::A, 0),
                (Tag::D, 0),
                (Tag::B, 1),
                (Tag::A, 1),
                (Tag::D, 1),
                (Tag::Replay, 0),
                (Tag::Replay, 1),
                (Tag::Model, 0),
                (Tag::Model, 1)
            ]
        );
        let mut an = vec![analysis(Vec::new()), analysis(Vec::new())];
        an[1].name = "q".into();
        let progs: Vec<Program> = ["p", "q"]
            .iter()
            .map(|n| Program {
                name: (*n).into(),
                rtl_fst: PathBuf::from(format!("{n}.fst")),
                rtl_vcd: PathBuf::new(),
                gate_vcd: PathBuf::new(),
            })
            .collect();
        let text = flow_steps(&an, &progs).unwrap();
        let doc: toml::Table = toml::from_str(&text).unwrap();
        let steps = doc["step"].as_array().unwrap();
        let reports: Vec<&str> = steps
            .iter()
            .filter(|s| s["command"].as_str() == Some("power.report"))
            .map(|s| s["path"].as_str().unwrap())
            .collect();
        // the default run is output 0 and is not a step of this flow
        for (tag, i) in order(2) {
            let idx = step_index(tag, i, 2).unwrap();
            let want = match tag {
                Tag::B => "power_b_",
                Tag::A => "power_a_",
                Tag::D => "power_d_",
                Tag::Replay => "power_replay_",
                Tag::Model => "power_model_",
            };
            assert_eq!(
                reports[idx - 1],
                format!("{want}{}", an[i].name),
                "{tag:?} {i}"
            );
        }
        assert_eq!(reports.len(), order(2).len());
        // every replay report follows its power.replay step
        let cmds: Vec<&str> = steps
            .iter()
            .map(|s| s["command"].as_str().unwrap())
            .collect();
        assert_eq!(cmds[6], "power.replay");
        assert_eq!(cmds[7], "power.report");
        // the model replay leaves the counts out; the other does not say so
        let replays: Vec<&toml::Value> = steps
            .iter()
            .filter(|s| s["command"].as_str() == Some("power.replay"))
            .collect();
        assert_eq!(replays.len(), 4);
        for (k, s) in replays.iter().enumerate() {
            let q = s["params"].as_table().unwrap();
            assert_eq!(q.get("cell_counts").is_some(), k >= 2, "replay {k}");
            if k >= 2 {
                assert_eq!(q["cell_counts"].as_bool(), Some(false));
            }
        }
        assert!(step_index(Tag::A, 2, 2).is_err());
    }
}
