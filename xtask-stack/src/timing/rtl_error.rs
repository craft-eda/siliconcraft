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
//! - **replay.** `power.replay` of the same trace, then `power.report`.
//!
//! The three runs and the replay are steps of one `sc` flow (the flow of `--power` and these
//! steps), so the power model is the same in all of them. Each net the replay simulates is
//! compared by its density ratio and its probability difference, by role (port, flop output,
//! derived) and, for derived nets, by the logic depth from the nearest given net (the least
//! number of combinational cells on a path from a matched port or a flop output). The nets the
//! replay does not simulate are a class of their own with their count and first names. The power
//! of every run is compared by group and part. `OpenSTA` is run on the same traces in `rtl_sta`.
//!
//! Work folder: `out/timing/ibex.minimal/rtl-trace/power/`. Limits: `[[replay]]` of
//! `bench/reference/timing.toml`.

use std::collections::{BTreeMap, HashMap};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use sc_db::library::{PinDirection, PinUse};
use sc_replay::netlist::NONE;
use sc_replay::{NetClass, Netlist, Params};
use sc_wave::Wave;
use serde::Deserialize;

use super::Tools;
use super::extracted::{DESIGN, LIMITS, setup_in};
use super::power::{GROUPS, activity_list, ours_in, power_knobs, read_nets, rel};
use super::rtl_exact::CLOCK;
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
    /// The activities of (a) and (b) for `power.report`.
    pub a_acts: Vec<(String, f64, f64)>,
    pub b_acts: Vec<(String, f64, f64)>,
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

/// The replay of `p`, the roles and depths of its nets and the activities of (a) and (b).
///
/// # Errors
/// A trace that does not replay.
#[allow(
    clippy::cast_precision_loss,
    clippy::too_many_lines,
    reason = "one pass: the replay, the sources, the depths, the rows"
)]
pub(super) fn analyse(nl: &Netlist<'_>, p: &Program) -> Result<Analysis> {
    let wave = Wave::open(&p.rtl_fst).map_err(|d| anyhow::anyhow!("{}", d.message))?;
    let begin = reset_release(&wave)?;
    let mut params = Params::new(SCOPE, CLOCK);
    params.begin = Some(begin);
    let rep = sc_replay::replay(nl, &wave, &params)
        .map_err(|d| anyhow::anyhow!("{}: {}", d.code().as_str(), d.message))?;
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
    let mut nets = Vec::new();
    let (mut a_acts, mut b_acts) = (Vec::new(), Vec::new());
    for pos in 0..nl.nets.len() {
        if rep.net(pos).is_none() {
            continue;
        }
        let name = nl.net_name(pos);
        let &(d, pr) = rows
            .get(&name)
            .with_context(|| format!("the replay annotation has no row for the net {name}"))?;
        match role[pos] {
            Role::Port => {
                a_acts.push((name.clone(), d, pr));
                b_acts.push((name.clone(), d, pr));
            }
            Role::FlopOut => a_acts.push((name.clone(), d, pr)),
            Role::Derived => {}
        }
        nets.push(NetRec {
            name,
            role: role[pos],
            depth: depth[pos],
            level: level[pos],
            d,
            p: pr,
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
    })
}

/// The groups of nets of the tables, in print order.
pub(super) const BUCKETS: [&str; 10] = [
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
];

/// The table row of a net.
pub(super) fn bucket(role: Role, depth: Option<u32>) -> usize {
    match (role, depth) {
        (Role::Port, _) => 0,
        (Role::FlopOut, _) => 1,
        (Role::Derived, None | Some(0)) => 9,
        (Role::Derived, Some(1)) => 2,
        (Role::Derived, Some(2)) => 3,
        (Role::Derived, Some(3)) => 4,
        (Role::Derived, Some(4)) => 5,
        (Role::Derived, Some(5..=8)) => 6,
        (Role::Derived, Some(9..=16)) => 7,
        (Role::Derived, Some(_)) => 8,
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
}

impl Stat {
    /// Adds a net: `r` the replayed (density, probability), `o` the estimate.
    pub fn add(&mut self, r: (f64, f64), o: (f64, f64)) {
        self.n += 1;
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
    pub derived: Stat,
    pub all: Stat,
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
    };
    // One toggle per cycle, in toggles per ns.
    let bound = 1.0 / an.period_ns * (1.0 + 1e-9);
    for (n, e) in an.nets.iter().zip(&cmp.est) {
        let Some(o) = *e else { continue };
        let r = (n.d, n.p);
        let d = match by {
            By::Nearest => n.depth,
            By::Level => n.level,
        };
        let over = u64::from(o.0 > bound);
        let b = &mut t.buckets[bucket(n.role, d)];
        b.add(r, o);
        b.over_bound += over;
        if n.role == Role::Derived {
            t.derived.add(r, o);
            t.derived.over_bound += over;
        }
        t.all.add(r, o);
        t.all.over_bound += over;
    }
    t
}

/// The table as text.
pub(super) fn render_table(title: &str, t: &Table) -> String {
    let mut out = String::new();
    let _ = writeln!(
        out,
        "    {title}: density ratio (estimate / replay) over the nets neither of which is idle \
         (idle:b both idle, idle:r replay idle, idle:e estimate idle); >1/cyc estimates above one \
         toggle per cycle; probability difference |estimate - replay|"
    );
    let _ = writeln!(
        out,
        "      {:<14} {:>6} {:>8} {:>8} {:>6} {:>6} {:>6} {:>7} {:>6} {:>6} {:>6} {:>6} {:>7} {:>6} {:>6}",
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
        "dp max"
    );
    let row = |out: &mut String, name: &str, s: &Stat| {
        let (a, b) = s.shares();
        let _ = writeln!(
            out,
            "      {name:<14} {:>6} {:>7.1}% {:>7.1}% {:>6.2} {:>6.2} {:>6.2} {:>7.2} {:>6} {:>6} {:>6} {:>6} {:>7.4} {:>6.4} {:>6.4}",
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
            s.dp_abs(1.0)
        );
    };
    for (i, name) in BUCKETS.iter().enumerate() {
        if t.buckets[i].n > 0 {
            row(&mut out, name, &t.buckets[i]);
        }
    }
    row(&mut out, "derived", &t.derived);
    row(&mut out, "all simulated", &t.all);
    out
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
    for (title, list, asc) in [
        ("largest ratio (either way)", &mut by_ratio, false),
        (
            "largest density added (toggles per ns)",
            &mut by_excess,
            false,
        ),
    ] {
        list.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
        let _ = asc;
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

/// The flow of the power runs: the flow of `--power` and the steps of the programs.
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
    for (i, a) in an.iter().enumerate() {
        steps.push(report(
            format!("power_b_{}", a.name),
            format!("out/nets_b{i}.tsv"),
            Some(&a.b_acts),
        ));
        steps.push(report(
            format!("power_a_{}", a.name),
            format!("out/nets_a{i}.tsv"),
            Some(&a.a_acts),
        ));
    }
    for (i, (a, p)) in an.iter().zip(progs).enumerate() {
        let mut t = toml::Table::new();
        t.insert("path".into(), format!("replay_{}", a.name).into());
        t.insert("command".into(), "power.replay".into());
        let mut q = toml::Table::new();
        q.insert("waveform".into(), p.rtl_fst.display().to_string().into());
        q.insert("scope".into(), SCOPE.into());
        q.insert("clock".into(), CLOCK.into());
        q.insert("begin".into(), i64::try_from(a.begin)?.into());
        t.insert("params".into(), toml::Value::Table(q));
        steps.push(toml::Value::Table(t));
        steps.push(report(
            format!("power_replay_{}", a.name),
            format!("out/nets_r{i}.tsv"),
            None,
        ));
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

/// The band of a value: relative, with a floor for values near 0.
const BAND: f64 = 0.05;
const FLOOR: f64 = 1e-3;

/// The values of `measured` that differ from their entry: a count exactly, every other value by
/// `|v - m| <= max(BAND |m|, FLOOR)`; a value with no entry and an entry with no value.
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
        let tol = if k.starts_with("count/") {
            0.0
        } else {
            (BAND * m.abs()).max(FLOOR)
        };
        if v.is_nan() || (v - m).abs() > tol {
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
    let mut report = String::new();
    let mut fail: Vec<String> = Vec::new();
    let mut sta_in = Vec::new();
    for (i, a) in an.iter().enumerate() {
        let nets_of = |tag: &str| read_nets(&wd.join(format!("out/nets_{tag}{i}.tsv")));
        let (nb, na, nr) = (nets_of("b")?, nets_of("a")?, nets_of("r")?);
        let (pb, pa, pr) = (
            ours_in(&run_dir, 1 + 2 * i)?,
            ours_in(&run_dir, 2 + 2 * i)?,
            ours_in(&run_dir, 1 + 2 * n + i)?,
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
        // Self checks: the replay step of the flow equals the replay computed here, and the
        // given nets of (a) are the replayed values.
        let get_r = map_of(&nr);
        let cr = lookup(a, &get_r);
        let mut differ = Vec::new();
        for (net, e) in a.nets.iter().zip(&cr.est) {
            if let Some(v) = e {
                let tol = 1e-6 * net.d.max(1e-12);
                if (v.0 - net.d).abs() > tol || (v.1 - net.p).abs() > 1e-9 {
                    differ.push(net.name.clone());
                }
            }
        }
        let _ = writeln!(
            report,
            "  replay step of the flow against the replay of this run: {} nets compared, {} not in \
             power.report, {} differ",
            cr.est.iter().flatten().count(),
            cr.missing.len(),
            differ.len()
        );
        if !cr.missing.is_empty() || !differ.is_empty() {
            fail.push(format!(
                "{name}: power.replay and the replay of the bench differ: {} nets missing (first: \
                 {}), {} differ (first: {})",
                cr.missing.len(),
                cr.missing
                    .iter()
                    .take(3)
                    .cloned()
                    .collect::<Vec<_>>()
                    .join(", "),
                differ.len(),
                differ
                    .iter()
                    .take(3)
                    .cloned()
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }
        measured.insert(format!("count/{name}/nets/simulated"), a.nets.len() as f64);
        measured.insert(format!("count/{name}/nets/other"), other_total as f64);
        for (variant, nets, power) in [("a", &na, &pa), ("b", &nb, &pb)] {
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
                    cmp.missing
                        .iter()
                        .take(3)
                        .cloned()
                        .collect::<Vec<_>>()
                        .join(", ")
                ));
            }
            report.push_str(&render_table(
                &format!("{what}, grouped by the least cells from a given net"),
                &tab,
            ));
            report.push_str(&render_table(
                &format!("{what}, derived nets grouped by the most cells from a given net"),
                &lev,
            ));
            report.push_str(&render_worst(a, &cmp));
            // The given nets are the replayed values.
            if variant == "a" {
                let bad = tab.buckets[0].n + tab.buckets[1].n
                    - tab.buckets[0].within10
                    - tab.buckets[1].within10;
                if bad > 0 || tab.buckets[0].ratios.iter().any(|q| (q - 1.0).abs() > 1e-6) {
                    fail.push(format!(
                        "{name} (a): {bad} given nets did not take the replayed density"
                    ));
                }
            }
            write_tsv(&wd, name, variant, a, &cmp)?;
            let key = |b: &str, s: &str| format!("{name}/{variant}/{b}/{s}");
            for (i, b) in BUCKETS.iter().enumerate() {
                let s = &tab.buckets[i];
                if s.n > 0 {
                    measured.insert(format!("count/{}", key(b, "nets")), s.n as f64);
                    let (w10, w2) = s.shares();
                    measured.insert(key(b, "within_10"), w10);
                    measured.insert(key(b, "within_2x"), w2);
                    if !s.ratios.is_empty() {
                        measured.insert(key(b, "ratio_p50"), s.ratio(0.5));
                    }
                }
            }
            for (i, b) in BUCKETS.iter().enumerate().skip(2) {
                let s = &lev.buckets[i];
                if s.n > 0 {
                    let b = b.replace("depth", "level");
                    measured.insert(format!("count/{}", key(&b, "nets")), s.n as f64);
                    measured.insert(key(&b, "within_2x"), s.shares().1);
                    if !s.ratios.is_empty() {
                        measured.insert(key(&b, "ratio_p50"), s.ratio(0.5));
                    }
                }
            }
            measured.insert(
                format!("count/{}", key("derived", "over_one_per_cycle")),
                tab.derived.over_bound as f64,
            );
            for (b, s) in [("derived", &tab.derived), ("all", &tab.all)] {
                let (w10, w2) = s.shares();
                measured.insert(format!("count/{}", key(b, "nets")), s.n as f64);
                measured.insert(key(b, "within_10"), w10);
                measured.insert(key(b, "within_2x"), w2);
                measured.insert(key(b, "ratio_p50"), s.ratio(0.5));
                measured.insert(key(b, "ratio_p90"), s.ratio(0.9));
                measured.insert(key(b, "dp_abs_p90"), s.dp_abs(0.9));
            }
            for g in MEASURED_GROUPS {
                for (pi, part) in PARTS.iter().enumerate() {
                    measured.insert(
                        format!("power/{name}/{variant}/{g}/{part}"),
                        rel(power[g][pi], pr[g][pi]),
                    );
                }
            }
        }
        report.push_str(&render_power(
            &format!("power of {name} by group, replay as the reference"),
            ("replay", &pr),
            &[("(a)", &pa), ("(b)", &pb), ("(c) default", &default_power)],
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
        sta_in.push((pr, pa, pb));
    }
    print!("{report}");
    std::fs::write(work.join("propagation-error.txt"), &report)?;
    let sta = super::rtl_sta::run(t, &wd, &plain, &an, progs, &sta_in)?;
    print!("{}", sta.report);
    std::fs::write(work.join("opensta.txt"), &sta.report)?;
    measured.extend(sta.measured);
    fail.extend(sta.failures);
    if !t.set.is_empty() {
        println!("  limits not checked: knobs set ({})", t.set.join(", "));
        return Ok(());
    }
    let bad = check_limits(&measured, &l.measured);
    if !bad.is_empty() {
        println!("  measured values, as entries:\n  [replay.measured]");
        for (k, v) in &measured {
            if k.starts_with("count/") {
                println!("  \"{k}\" = {v}");
            } else {
                println!("  \"{k}\" = {v:.5}");
            }
        }
    }
    fail.extend(bad);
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
    let mut out =
        String::from("net\trole\tdepth\treplay_density\treplay_prob\test_density\test_prob\n");
    for (n, e) in a.nets.iter().zip(&cmp.est) {
        let (d, p) = e.unwrap_or((f64::NAN, f64::NAN));
        let _ = writeln!(
            out,
            "{}\t{:?}\t{}\t{:e}\t{}\t{d:e}\t{p}",
            n.name,
            n.role,
            n.depth.map_or("-".to_owned(), |d| d.to_string()),
            n.d,
            n.p
        );
    }
    let dir = wd.parent().context("no work folder")?.join(name);
    std::fs::write(dir.join(format!("prop_{variant}.tsv")), out)?;
    Ok(())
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
        assert_eq!(bucket(Port, Some(0)), 0);
        assert_eq!(bucket(FlopOut, Some(0)), 1);
        assert_eq!(bucket(Derived, Some(1)), 2);
        assert_eq!(bucket(Derived, Some(4)), 5);
        assert_eq!(bucket(Derived, Some(5)), 6);
        assert_eq!(bucket(Derived, Some(8)), 6);
        assert_eq!(bucket(Derived, Some(9)), 7);
        assert_eq!(bucket(Derived, Some(16)), 7);
        assert_eq!(bucket(Derived, Some(17)), 8);
        assert_eq!(bucket(Derived, None), 9);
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

    #[test]
    fn limits_are_exact_for_counts_and_banded_for_values() {
        let lim: BTreeMap<String, f64> = [("count/n", 10.0), ("x", 1.0), ("y", 0.0)]
            .iter()
            .map(|(k, v)| ((*k).to_owned(), *v))
            .collect();
        let ok: BTreeMap<String, f64> = [("count/n", 10.0), ("x", 1.04), ("y", 0.0005)]
            .iter()
            .map(|(k, v)| ((*k).to_owned(), *v))
            .collect();
        assert_eq!(check_limits(&ok, &lim), Vec::<String>::new());
        let bad: BTreeMap<String, f64> = [("count/n", 11.0), ("x", 1.06), ("z", 1.0)]
            .iter()
            .map(|(k, v)| ((*k).to_owned(), *v))
            .collect();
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
        NetRec {
            name: name.to_owned(),
            role: Role::Derived,
            depth,
            level: depth,
            d,
            p: 0.5,
        }
    }

    fn analysis(nets: Vec<NetRec>) -> Analysis {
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
        }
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
}
