//! The prefix graph of the final adder of a sum from the arrival times of its operand bits
//! (the output profile of the counter tree of [`crate::tdm`]), under a bound on the fanout and
//! with no wire tracks (Harris `t = 0`, [`PrefixGraph::tracks`] at most 1).
//!
//! The graphs come from the bottom-up enumeration of Roy, Choudhury, Puri and Pan
//! \[@roy14adder\] ([`crate::prefix_enum`]), which takes the arrival level of each input bit, the
//! required level of each output bit and a bound on the fanout. The level of a prefix cell is that
//! of the recurrence of Held and Spirkl \[@heldspirkl14, Prop. 2.1\], `max(lo + 2, hi + 1)`
//! ([`HI_STEP`], [`LO_STEP`]), and one level is a time taken from the kit: the delay of one serial
//! step of the cover, measured on the library ([`crate::adders::serial_step`]), over the two levels
//! of a low operand ([`Bounds::unit`]). This module turns the arrival times of a sum into levels,
//! and the required times of its outputs ([`Bounds::required`], else the least feasible level
//! bound and the next few), asks for the graphs of the size band within `Delta` of the least for
//! every fanout bound of [`fanout_sweep`], and ranks graphs by the delay of their logic circuit.
//!
//! The delay of a graph is that of its logic circuit and not its prefix depth, as Held and
//! Spirkl \[@heldspirkl14\] show: a prefix cell takes the generate of its low operand through an
//! AND and an OR and the generate of its high operand through the OR, so a graph is ranked by
//! [`delay`] under per-gate delays ([`GateDelays`]), here the delays of the cells of the library
//! with the load of each net by the cell that drives it. The circuit is that of their Fig. 1 (a
//! prefix cell is the generate cell `g | p & g'` and an AND for the propagate) with the XOR of the
//! operand bits as the propagate of a leaf, so the propagate of a leaf comes later than its
//! generate; their Proposition 2.1 assumes it one unit earlier, which holds for the circuit
//! without the XOR. The model alone does not rank graphs of different depth well, because a
//! mapper merges cells; [`candidates`] hands the graphs to a ranking by the cover of the kit
//! ([`choose_ranked`]), as the datapath step ranks its candidates.
//!
//! UFO-MAC \[@ufomac24\] starts the adder as a ripple adder where the arrival rises, a fast prefix
//! structure where it is flat and a carry increment adder where it falls, and then tunes depth and
//! fanout against a fitted delay model. Here the starts are not fixed by regions: the
//! enumeration finds the graph of least size that meets the levels, which is serial where the
//! arrival is late-rising and parallel where it is flat, and the tuning is the ranking by the kit.
//!
//! The thesis of Zimmermann (ETH, 1997) is not used. The paper of 2009 \[@zimmermann09\] only says
//! that a prefix structure can follow a bit-level profile.
//!
//! Cost: one enumeration per level bound ([`crate::prefix_enum`]), serial per region (a region is
//! one task of its caller) and parallel over the graphs of a width inside the enumeration; the
//! result does not depend on the thread count.

use crate::matchlib::MatchLib;
use crate::prefix::{AdderArch, PrefixGraph};
use crate::prefix_enum::{Found, Levels, Options, enumerate};
use craft_core::id::LibCellId;

/// The delays of the gates of an adder, in one unit (fs for a library, gate units for
/// [`GateDelays::units`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GateDelays {
    /// The generate of a bit, an AND of the operand bits.
    pub leaf_g: u64,
    /// The propagate of a bit, an XOR of the operand bits.
    pub leaf_p: u64,
    /// The generate output of a prefix cell, from the generate of its high operand.
    pub g_hi: u64,
    /// The generate output of a prefix cell, from the propagate of its high operand.
    pub g_p: u64,
    /// The generate output of a prefix cell, from the generate of its low operand.
    pub g_lo: u64,
    /// The propagate output of a prefix cell, an AND.
    pub p: u64,
    /// The sum, an XOR of the propagate and the carry.
    pub sum: u64,
    /// The extra delay of a net that drives `n` gate pins, by `n` (the last entry for more), for
    /// each kind of driver: the AND of a leaf generate, the XOR of a leaf propagate, the generate
    /// cell and the AND of a prefix propagate. Empty: no load term (the units of the papers).
    pub load: Loads,
}

/// The load term of each driver of an adder.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Loads {
    /// The AND of a leaf generate.
    pub leaf_g: Vec<u64>,
    /// The XOR of a leaf propagate.
    pub leaf_p: Vec<u64>,
    /// The generate cell of a prefix cell.
    pub cell_g: Vec<u64>,
    /// The AND of a prefix propagate.
    pub cell_p: Vec<u64>,
}

/// The function of the generate cell of a prefix cell, `g | p & g'`, over the leaves
/// `(g, p, g')`: the table `0xEA`.
pub const GENERATE_TABLE: u64 = 0xEA;

/// The most pins of one net that [`Loads`] has an entry for.
const MAX_PINS: usize = 160;

impl GateDelays {
    /// The units of Held and Spirkl: an AND or an OR is 1, an XOR 2, so a low operand costs 2
    /// and a high one 1.
    #[must_use]
    pub fn units() -> GateDelays {
        GateDelays {
            leaf_g: 1,
            leaf_p: 2,
            g_hi: 1,
            g_p: 2,
            g_lo: 2,
            p: 1,
            sum: 2,
            load: Loads::default(),
        }
    }

    /// The smallest usable cell with the function of the generate of a prefix cell
    /// ([`GENERATE_TABLE`], up to the NPN class, preferring a match with no negation), or `None`.
    #[must_use]
    pub fn generate_cell(lib: &MatchLib) -> Option<LibCellId> {
        pick(lib, GENERATE_TABLE, 3).map(|m| m.0)
    }

    /// The delays of the library: the smallest usable cells that compute the AND and the XOR of
    /// two inputs and `g | p & g'` ([`GENERATE_TABLE`]; the leaves are `g`, `p`, `g'`), each at
    /// the delay `pin_delay(cell, pin)` of its pin (fs), and the load term of each driver
    /// `load_delay(cell, pins)`. A library with no cell for the generate gets the AND for its high
    /// operand and two ANDs for the others. `None` when the library has no AND or XOR at all.
    #[must_use]
    pub fn from_lib(
        lib: &MatchLib,
        pin_delay: &dyn Fn(LibCellId, u16) -> Option<u64>,
        load_delay: &dyn Fn(LibCellId, usize) -> u64,
    ) -> Option<GateDelays> {
        let (and_cell, and) = cell_pin_delays(lib, 0x8, 2, pin_delay)?;
        let (xor_cell, xor) = cell_pin_delays(lib, 0x6, 2, pin_delay)?;
        let and_max = and.iter().copied().max()?;
        let xor_max = xor.iter().copied().max()?;
        let (gen_cell, g_hi, g_p, g_lo) = match cell_pin_delays(lib, GENERATE_TABLE, 3, pin_delay) {
            Some((c, d)) => (c, d[0], d[1], d[2]),
            None => (and_cell, and_max, 2 * and_max, 2 * and_max),
        };
        let table = |cell: LibCellId| (0..=MAX_PINS).map(|n| load_delay(cell, n)).collect();
        Some(GateDelays {
            leaf_g: and_max,
            leaf_p: xor_max,
            g_hi,
            g_p,
            g_lo,
            p: and_max,
            sum: xor_max,
            load: Loads {
                leaf_g: table(and_cell),
                leaf_p: table(xor_cell),
                cell_g: table(gen_cell),
                cell_p: table(and_cell),
            },
        })
    }
}

/// The smallest cell that computes the table `tt` of `k` leaves, the first match without negations
/// else the first match, with the leaf of each of its pins.
pub(crate) fn pick(lib: &MatchLib, tt: u64, k: u8) -> Option<(LibCellId, [u8; 6])> {
    let all = lib.matches(tt, k);
    let m = all
        .iter()
        .find(|m| m.in_neg == 0 && !m.out_neg)
        .or_else(|| all.first())?;
    Some((m.cell, m.perm))
}

/// The cell for the table `tt` and the delay of each of its leaves.
fn cell_pin_delays(
    lib: &MatchLib,
    tt: u64,
    k: u8,
    pin_delay: &dyn Fn(LibCellId, u16) -> Option<u64>,
) -> Option<(LibCellId, Vec<u64>)> {
    let (cell, perm) = pick(lib, tt, k)?;
    let mut pins = lib.var_pins(cell)?.to_vec();
    pins.sort_unstable();
    let mut out = vec![0u64; usize::from(k)];
    for (slot, &pin) in pins.iter().enumerate().take(usize::from(k)) {
        let leaf = usize::from(perm[slot]);
        let d = pin_delay(cell, pin)?;
        out[leaf] = out[leaf].max(d);
    }
    Some((cell, out))
}

/// The times of the generate and the propagate of a signal.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Default)]
pub struct Gp {
    /// The generate.
    pub g: u64,
    /// The propagate.
    pub p: u64,
}

impl Gp {
    /// The time of the prefix cell of the operands `hi` and `lo`, before the load of its nets.
    #[must_use]
    pub fn cell(hi: Gp, lo: Gp, d: &GateDelays) -> Gp {
        Gp {
            g: (hi.g + d.g_hi).max(hi.p + d.g_p).max(lo.g + d.g_lo),
            p: hi.p.max(lo.p) + d.p,
        }
    }
}

/// The leaf times of operand bits that arrive at `arrive`.
#[must_use]
pub fn leaves(arrive: &[u64], d: &GateDelays) -> Vec<Gp> {
    arrive
        .iter()
        .map(|&t| Gp {
            g: t + d.leaf_g,
            p: t + d.leaf_p,
        })
        .collect()
}

/// The gate pins that read the generate and the propagate of each cell: a reader of a cell reads
/// its generate once and its propagate once (as the low operand) or twice (as the high operand,
/// by the AND of the propagates and the generate cell); the sum gates read the propagate of every
/// position and the generate of every output prefix.
fn pins(graph: &PrefixGraph) -> (Vec<usize>, Vec<usize>) {
    let m = graph.positions();
    let mut g = vec![0usize; m + graph.combs.len()];
    let mut p = vec![0usize; m + graph.combs.len()];
    for &(hi, lo) in &graph.combs {
        g[hi] += 1;
        g[lo] += 1;
        p[hi] += 2;
        p[lo] += 1;
    }
    for pin in p.iter_mut().take(m) {
        *pin += 1;
    }
    for &c in &graph.top {
        g[c] += 1;
    }
    (g, p)
}

/// The load term of a net that drives `n` pins from a driver with the table `t`.
fn load(t: &[u64], n: usize) -> u64 {
    t.get(n).or_else(|| t.last()).copied().unwrap_or(0)
}

/// The time of every cell of `graph` from the leaf times, with the load of every net by the cell
/// that drives it.
#[must_use]
pub fn cell_times(graph: &PrefixGraph, leaf: &[Gp], d: &GateDelays) -> Vec<Gp> {
    let (gp, pp) = pins(graph);
    let mut t: Vec<Gp> = leaf.to_vec();
    for (c, x) in t.iter_mut().enumerate() {
        x.g += load(&d.load.leaf_g, gp[c]);
        x.p += load(&d.load.leaf_p, pp[c]);
    }
    for &(hi, lo) in &graph.combs {
        let c = t.len();
        let mut x = Gp::cell(t[hi], t[lo], d);
        x.g += load(&d.load.cell_g, gp[c]);
        x.p += load(&d.load.cell_p, pp[c]);
        t.push(x);
    }
    t
}

/// The delay of the adder over `graph`: the latest sum or carry out, the sum of position `i`
/// an XOR of its propagate and the carry of the prefix below it.
#[must_use]
pub fn delay(graph: &PrefixGraph, leaf: &[Gp], d: &GateDelays) -> u64 {
    let t = cell_times(graph, leaf, d);
    let mut worst = 0;
    for i in 0..leaf.len() {
        let sum = if i == 0 {
            t[0].p
        } else {
            t[i].p.max(t[graph.top[i - 1]].g) + d.sum
        };
        worst = worst.max(sum);
    }
    worst.max(graph.top.last().map_or(0, |&c| t[c].g))
}

/// The most operator levels on a path from leaf `pos` to any prefix output: how many cells the
/// bit passes.
#[must_use]
pub fn levels_from(graph: &PrefixGraph, pos: usize) -> u32 {
    let m = graph.positions();
    // `long[c]`: the most levels from the leaf to cell `c`, 0 when the leaf does not reach it.
    let mut reach = vec![false; m + graph.combs.len()];
    let mut long = vec![0u32; m + graph.combs.len()];
    reach[pos] = true;
    for (k, &(hi, lo)) in graph.combs.iter().enumerate() {
        let c = m + k;
        let best = [hi, lo]
            .into_iter()
            .filter(|&x| reach[x])
            .map(|x| long[x])
            .max();
        if let Some(b) = best {
            reach[c] = true;
            long[c] = b + 1;
        }
    }
    graph
        .top
        .iter()
        .filter(|&&c| reach[c])
        .map(|&c| long[c])
        .max()
        .unwrap_or(0)
}

/// The faults of the builder, for the tests that must fail.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub enum ProfileFault {
    /// The builder of the profile.
    #[default]
    None,
    /// The builder reads every arrival as equal (the graphs for a flat profile).
    IgnoreProfile,
    /// The bounds on the fanout and the tracks are not given to the enumeration.
    SkipBounds,
}

/// What the high operand of a prefix cell adds to the level of the enumeration, in the recurrence
/// `t = max(t_lo + 2, t_hi + 1)` of Held and Spirkl \[@heldspirkl14, Prop. 2.1\].
pub const HI_STEP: u32 = 1;

/// What the low operand of a prefix cell adds to the level (see [`HI_STEP`]).
pub const LO_STEP: u32 = 2;

/// The levels of the outputs of `graph` from the levels `arrival` of its inputs under the
/// recurrence of Held and Spirkl (`max(lo + LO_STEP, hi + HI_STEP)`).
#[must_use]
pub fn output_levels(graph: &PrefixGraph, arrival: &[u32]) -> Vec<u32> {
    let mut lv: Vec<u32> = arrival.to_vec();
    for &(hi, lo) in &graph.combs {
        let level = (lv[hi] + HI_STEP).max(lv[lo] + LO_STEP);
        lv.push(level);
    }
    graph.top.iter().map(|&c| lv[c]).collect()
}

/// The bounds and the model the graphs are built under.
#[derive(Copy, Clone, Debug)]
pub struct Bounds<'a> {
    /// The gate delays.
    pub delays: &'a GateDelays,
    /// The most cells that read one cell; the graphs are also built for the smaller bounds of
    /// [`fanout_sweep`].
    pub fanout: usize,
    /// The time of one level (fs): the delay of one serial step of the cover in the kit, measured
    /// on the library ([`crate::adders::serial_step`]), over the [`LO_STEP`] levels that it is.
    pub unit: u64,
    /// The time each output is needed at (fs), the time of the sum bit after prefix output `k`
    /// (the carry out for the last), or `None` for one level bound for all outputs: the least that
    /// has a graph and the next [`Bounds::extra_levels`].
    pub required: Option<&'a [u64]>,
    /// With no `required`, the graphs of this many level bounds above the least feasible are built.
    pub extra_levels: u32,
    /// `Delta` of the enumeration ([`EPSILON`]).
    pub epsilon: u32,
    /// The graphs kept for each size ([`KEEP`]).
    pub keep: usize,
    /// The graphs of one search that go on to the ranking by the kit ([`OFFERED`]).
    pub offered: usize,
    /// The fault of the tests.
    pub fault: ProfileFault,
}

/// The graphs kept for each size by the enumeration under a bound on the fanout and the tracks
/// (the first ones in the order of the enumeration). Our rule: the paper stores a fixed number it
/// does not give, and the counts under these bounds are too large to hold (24 bits with 8 readers
/// and one track take 15 s and 213 MB with no limit). At 32 bits with 16 readers and equal arrivals
/// the least level bound that has a graph is 11 with 64 graphs for each size and 10, that of
/// Sklansky, with 256.
pub const KEEP: usize = 256;

/// `Delta` of the enumeration: the paper takes 3 and says that a bound on the fanout needs a larger
/// value (20 for 64 bits and a fanout of 2). Under non-uniform arrivals and 8 readers the least
/// level bound that has a graph at 52 bits is 30 with 8 and 22 with 64 (a regular graph reaches 25),
/// at 64 bits 31 and 25 (regular 31), so the adders take 64. The prefix structure restriction of the
/// paper is not used: its optimality is proved without a bound on the fanout.
pub const EPSILON: u32 = 64;

/// The graphs of one search that go to the ranking by the kit, the first in the order of model
/// delay (a cover costs a mapping, so the size band within `Delta`, thousands of graphs, is cut by
/// the model before the cover). The model ranks the graphs of a band poorly against the cover (a
/// rank correlation of 0.17 over the bench cases), so the cut is a measured size: of 24 bench cases
/// (16, 32 and 52 bits) 14 have a better best graph with 32 offered than with 8 (up to 5.3 percent
/// less delay), and of 16 cases (16 and 32 bits) 8 have a better one with 128 than with 32, by at
/// most 0.9 percent.
pub const OFFERED: usize = 32;

/// The arrival level of each bit: the arrival time above the earliest bit in units of `unit` (fs),
/// rounded up.
#[must_use]
pub fn arrival_levels(arrive: &[u64], unit: u64) -> Vec<u32> {
    let unit = unit.max(1);
    let first = arrive.iter().copied().min().unwrap_or(0);
    arrive
        .iter()
        .map(|&t| u32::try_from((t - first).div_ceil(unit)).unwrap_or(u32::MAX))
        .collect()
}

/// The required level of each output from the time it is needed at: the time above the earliest
/// arrival, less the leaf generate and the sum gate, in units of `unit`, rounded down (0 when it
/// is needed before it can be ready).
#[must_use]
pub fn required_levels(required: &[u64], arrive: &[u64], d: &GateDelays, unit: u64) -> Vec<u32> {
    let unit = unit.max(1);
    let first = arrive.iter().copied().min().unwrap_or(0) + d.leaf_g + d.sum;
    required
        .iter()
        .map(|&t| u32::try_from(t.saturating_sub(first) / unit).unwrap_or(u32::MAX))
        .collect()
}

/// The fanout bounds that graphs are built for: `fanout`, then half of it down to 2 (smaller
/// bounds give more nodes and fewer readers, which the kit may rank better).
#[must_use]
pub fn fanout_sweep(fanout: usize) -> Vec<usize> {
    let mut out = vec![fanout];
    let mut f = fanout / 2;
    while f >= 2 {
        out.push(f);
        f /= 2;
    }
    out
}

/// The searches of one fanout bound that have a graph: from the required times, or the least
/// feasible common level and the next `extra_levels`; each is its result, run once.
fn level_searches(
    arrival: &[u32],
    arrive: &[u64],
    bounds: &Bounds<'_>,
    opts: Options,
) -> Vec<Found> {
    let m = arrival.len();
    let run = |required: &[u32]| enumerate(Levels { arrival, required }, opts);
    if let Some(req) = bounds.required {
        return run(&required_levels(req, arrive, bounds.delays, bounds.unit))
            .into_iter()
            .collect();
    }
    let start = arrival.iter().copied().max().unwrap_or(0) + HI_STEP;
    let last = start + LO_STEP * u32::try_from(m).unwrap_or(u32::MAX);
    let mut out: Vec<Found> = Vec::new();
    for level in start..=last {
        if let Some(f) = run(&vec![level; m]) {
            out.push(f);
            if out.len() > bounds.extra_levels as usize {
                break;
            }
        }
    }
    out
}

/// The graphs of the search for each fanout bound of [`fanout_sweep`] and each level bound, the
/// graphs of least size and of the sizes within `Delta` above it, the first [`OFFERED`] of each
/// search in order of model delay, without repeats; empty when the bounds leave no graph. Every
/// graph has at most `bounds.fanout` readers of a cell and at most one wiring track.
#[must_use]
pub fn profile_graphs(arrive: &[u64], bounds: &Bounds<'_>) -> Vec<PrefixGraph> {
    let m = arrive.len();
    let flat = vec![0u64; m];
    let seen: &[u64] = if bounds.fault == ProfileFault::IgnoreProfile {
        &flat
    } else {
        arrive
    };
    let arrival = arrival_levels(seen, bounds.unit);
    let skip = bounds.fault == ProfileFault::SkipBounds;
    let real = leaves(seen, bounds.delays);
    let sweep = if skip {
        vec![usize::MAX]
    } else {
        fanout_sweep(bounds.fanout)
    };
    let mut out: Vec<PrefixGraph> = Vec::new();
    for fanout in sweep {
        let opts = Options {
            epsilon: bounds.epsilon,
            keep: (!skip).then_some(bounds.keep),
            band: bounds.keep,
            fanout,
            one_track: !skip,
            hi_step: HI_STEP,
            lo_step: LO_STEP,
            ..Options::default()
        };
        for f in level_searches(&arrival, seen, bounds, opts) {
            let mut graphs: Vec<PrefixGraph> = f
                .graphs
                .into_iter()
                .chain(f.band.into_iter().map(|b| b.1))
                .collect();
            graphs.sort_by_key(|g| (delay(g, &real, bounds.delays), g.combs.len()));
            for g in graphs.into_iter().take(bounds.offered) {
                if !out.contains(&g) {
                    out.push(g);
                }
            }
        }
    }
    out
}

/// A graph that is offered to the ranking by the kit.
#[derive(Clone, Debug)]
pub struct Candidate {
    /// The graph.
    pub graph: PrefixGraph,
    /// The architecture when it is a catalogue graph, `None` for a graph of the enumeration.
    pub arch: Option<AdderArch>,
    /// The delay of the graph in the model of the builder.
    pub model: u64,
}

/// The graphs that go to the ranking by the kit: the graphs of the profile ([`profile_graphs`])
/// and every graph of the catalogue over the same positions that meets the same bounds (readers
/// of a cell at most the fanout, at most one track), in order of model delay, then cells, then
/// generation. The first choice sees Kogge-Stone as a catalogue graph of its own, not through
/// this list.
#[must_use]
pub fn candidates(arrive: &[u64], bounds: &Bounds<'_>) -> Vec<Candidate> {
    let m = arrive.len();
    let real = leaves(arrive, bounds.delays);
    let mut out: Vec<Candidate> = Vec::new();
    for a in AdderArch::catalogue(m) {
        let g = a.graph(m);
        if g.max_readers() <= bounds.fanout && g.tracks() <= 1 {
            out.push(Candidate {
                model: delay(&g, &real, bounds.delays),
                graph: g,
                arch: Some(a),
            });
        }
    }
    for g in profile_graphs(arrive, bounds) {
        if out.iter().any(|c| c.graph.signature() == g.signature()) {
            continue;
        }
        out.push(Candidate {
            model: delay(&g, &real, bounds.delays),
            graph: g,
            arch: None,
        });
    }
    out.sort_by_key(|c| (c.model, c.graph.combs.len()));
    out
}

/// The candidate that `rank` (the delay in the kit and the area, from a cover of the candidate;
/// `None` when it cannot be ranked) puts first: the least delay, then the least area, then the
/// earlier in the order of [`candidates`].
#[must_use]
pub fn choose_ranked(
    arrive: &[u64],
    bounds: &Bounds<'_>,
    rank: &dyn Fn(&Candidate) -> Option<(u64, f64)>,
) -> Option<Candidate> {
    let mut best: Option<(u64, f64, Candidate)> = None;
    for c in candidates(arrive, bounds) {
        let Some((d, a)) = rank(&c) else { continue };
        if best.as_ref().is_none_or(|b| (d, a) < (b.0, b.1)) {
            best = Some((d, a, c));
        }
    }
    best.map(|b| b.2)
}
