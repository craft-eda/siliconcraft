//! The cut of a clock tree for the timing diagram: the nodes that are visible, each with its
//! arrival, and for what is not visible the aggregates of its subtree.
//!
//! Aggregates. [`TreeAgg`] holds, for every node, the counts of its subtree (sinks, buffers,
//! inverters, gates) and the smallest and largest sink arrival for early and late, rising and
//! falling edge at the pin. It is made once per timer, bottom-up and by depth: the record is
//! breadth-first, so the nodes of a depth are one run and a node reads its children in the run
//! below. The units of a depth run in parallel, so the aggregates do not depend on the thread
//! count. A served view keeps them in its timer model (`TimerModel::cached`), so they live and die
//! with the timer and its knobs; a session builds them for the call. Memory: 64 bytes per node
//! and 16 per node for the arrivals.
//!
//! The cut. It starts at the root and opens nodes breadth-first until `budget` nodes are visible;
//! `expand` opens a node whatever the budget and `collapse` keeps one closed. A node whose children
//! are sinks is a driver: it is not opened, and its sinks are `ticks` quantiles of their arrivals
//! (k values per kind, never the sinks themselves). Steiner points are not nodes of the diagram:
//! a node's children are found through them. The cost of a cut is the visible nodes (one read of
//! the timer for their pins), plus the direct sinks of the drivers it shows; with the cached
//! aggregates it never visits the tree.

use std::collections::BTreeSet;

use craft_api::diag::Diagnostic;
use craft_kernel::Ctx;
use sc_ctree::record::{Role, Tree};
use sc_ctree::{ClockTreeRecord, Obj};
use sc_timing::skew::{PinClockTimes, SinkKind, SinkLatency};
use sc_timing::{ClockId, El, Rf, VertexId};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// The default number of visible nodes of a cut.
pub const DEFAULT_BUDGET: u32 = 200;
/// The most visible nodes of a cut.
pub const MAX_BUDGET: u32 = 2000;
/// The default number of ticks per kind.
pub const DEFAULT_TICKS: u32 = 14;
/// The most ticks per kind.
pub const MAX_TICKS: u32 = 64;

/// The index of a kind in `[early rise, early fall, late rise, late fall]`.
fn kind(el: El, rf: Rf) -> usize {
    el.idx() * 2 + rf.idx()
}

/// What a cut asks.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CutParams {
    /// The most nodes the cut shows (200 without it, at most 5000): the nodes are opened
    /// breadth-first until that many are visible.
    #[serde(default)]
    pub budget: Option<u32>,
    /// Nodes of the tree to open whatever the budget.
    #[serde(default)]
    pub expand: Vec<u32>,
    /// Nodes of the tree to keep closed.
    #[serde(default)]
    pub collapse: Vec<u32>,
    /// The number of ticks (quantiles of the sink arrivals) a driver gives per kind (14 without
    /// it, at most 64).
    #[serde(default)]
    pub ticks: Option<u32>,
}

/// The counts and the sink arrival range of a subtree.
#[derive(Clone, Copy, Debug)]
pub struct Agg {
    sinks: u32,
    buffers: u32,
    inverters: u32,
    gates: u32,
    min: [f32; 4],
    max: [f32; 4],
    /// The box of the positions of the nodes of the subtree: `[x0, y0, x1, y1]` in DBU.
    bbox: [i32; 4],
}

impl Agg {
    fn own(role: Role, sink: [f32; 4], at: [i32; 2]) -> Agg {
        let mut a = Agg {
            sinks: 0,
            buffers: 0,
            inverters: 0,
            gates: 0,
            min: [f32::INFINITY; 4],
            max: [f32::NEG_INFINITY; 4],
            bbox: [at[0], at[1], at[0], at[1]],
        };
        match role {
            Role::Sink => {
                a.sinks = 1;
                for (k, &x) in sink.iter().enumerate() {
                    a.min[k] = a.min[k].min(x);
                    a.max[k] = a.max[k].max(x);
                }
            }
            Role::Buffer => a.buffers = 1,
            Role::Inverter => a.inverters = 1,
            Role::Gate => a.gates = 1,
            Role::Root | Role::Steiner => {}
        }
        a
    }

    fn merge(&mut self, o: &Agg) {
        self.sinks += o.sinks;
        self.buffers += o.buffers;
        self.inverters += o.inverters;
        self.gates += o.gates;
        for k in 0..4 {
            self.min[k] = self.min[k].min(o.min[k]);
            self.max[k] = self.max[k].max(o.max[k]);
        }
        self.bbox = [
            self.bbox[0].min(o.bbox[0]),
            self.bbox[1].min(o.bbox[1]),
            self.bbox[2].max(o.bbox[2]),
            self.bbox[3].max(o.bbox[3]),
        ];
    }
}

/// The aggregates of every node of one tree and the arrival of every sink.
#[derive(Debug)]
pub struct TreeAgg {
    /// The first node of each depth.
    starts: Vec<u32>,
    /// The aggregates of the nodes of each depth, in node order.
    aggs: Vec<Vec<Agg>>,
    /// The arrival of every node that has one: the register sinks and the pins of the clock
    /// network (NaN for a Steiner point and for a node with no propagated clock).
    arr: Vec<[f32; 4]>,
}

impl TreeAgg {
    /// The aggregate of node `n`.
    fn agg(&self, n: u32) -> &Agg {
        let d = self.starts.partition_point(|&s| s <= n).saturating_sub(1);
        &self.aggs[d][(n - self.starts[d]) as usize]
    }

    /// The arrival of node `i`: its own, or for a Steiner point the one of the nearest node
    /// above that has one.
    #[must_use]
    pub fn arrival(&self, t: &Tree, mut i: u32) -> [f32; 4] {
        while t.role(i) == Role::Steiner {
            match t.parent(i) {
                Some(p) => i = p,
                None => break,
            }
        }
        self.arr[i as usize]
    }

    /// The aggregates of the nodes, built bottom-up by depth (see the module comment) from the
    /// arrival of each node that has one `(node, [early rise, early fall, late rise, late fall])`.
    ///
    /// Every pass over the nodes runs in parallel in units of [`UNIT`] nodes and writes its output
    /// in place (an indexed parallel collect): the arrival array, and the aggregates of each depth
    /// from the depth below. The arrays are not joined by a serial copy.
    #[must_use]
    #[allow(
        clippy::many_single_char_names,
        reason = "t the tree, n its nodes, r the run of a depth, a an aggregate, i a node, p a pair"
    )]
    pub fn build(t: &Tree, mut sink_arr: Vec<(u32, [f32; 4])>) -> TreeAgg {
        use rayon::prelude::*;
        let n = t.len() as usize;
        craft_kernel::sort_by_key(&mut sink_arr, |p| p.0);
        let arr: Vec<[f32; 4]> = (0..t.len())
            .into_par_iter()
            .with_min_len(UNIT as usize)
            .map(|i| {
                sink_arr
                    .binary_search_by_key(&i, |p| p.0)
                    .map_or([f32::NAN; 4], |k| sink_arr[k].1)
            })
            .collect();
        debug_assert_eq!(arr.len(), n);
        let ranges = sc_ctree::report::depth_ranges(t, 0);
        let mut aggs: Vec<Vec<Agg>> = vec![Vec::new(); ranges.len()];
        for di in (0..ranges.len()).rev() {
            let r = &ranges[di];
            let below = aggs.get(di + 1);
            let next_start = ranges.get(di + 1).map_or(0, |x| x.start);
            let level: Vec<Agg> = (r.start..r.end)
                .into_par_iter()
                .with_min_len(UNIT as usize)
                .map(|i| {
                    let p = t.at(i);
                    let mut a = Agg::own(t.role(i), arr[i as usize], [p.x, p.y]);
                    if let Some(below) = below {
                        for c in t.children(i) {
                            a.merge(&below[(c - next_start) as usize]);
                        }
                    }
                    a
                })
                .collect();
            aggs[di] = level;
        }
        TreeAgg {
            starts: ranges.iter().map(|r| r.start).collect(),
            aggs,
            arr,
        }
    }
}

/// The nodes handled together by one task.
const UNIT: u32 = 1024;

/// The arrival of each register sink node `(node, [early rise, early fall, late rise, late fall])`
/// in ps: for each edge at the pin the earliest early and the latest late latency over the
/// propagated register entries of `clocks`; a kind without a value is NaN. `pins` are the sink
/// pins of the tree `(tree, vertex, node)` and `sinks` the entries of the timer at them.
///
/// # Errors
/// The error of the parallel map.
pub fn sink_arrivals(
    pins: &[(u32, VertexId, u32)],
    sinks: &[SinkLatency],
    clocks: &[ClockId],
) -> Result<Vec<(u32, [f32; 4])>, Diagnostic> {
    let starts: Vec<usize> = (0..pins.len()).step_by(UNIT as usize).collect();
    let parts = craft_kernel::try_map(&starts, |_, &lo| {
        let hi = pins.len().min(lo + UNIT as usize);
        let mut out = Vec::new();
        for &(_, v, node) in &pins[lo..hi] {
            let a = sinks.partition_point(|s| s.pin < v);
            let b = sinks.partition_point(|s| s.pin <= v);
            let mut arr = [f32::NAN; 4];
            let mut any = false;
            for s in sinks[a..b].iter().filter(|s| {
                s.kind == SinkKind::Register && s.propagated && clocks.contains(&s.clock)
            }) {
                any = true;
                for rf in Rf::ALL {
                    for el in [El::Early, El::Late] {
                        let k = kind(el, rf);
                        #[allow(clippy::cast_possible_truncation, reason = "ps at f32 precision")]
                        let x = s.latency(el, rf) as f32;
                        arr[k] = match el {
                            El::Early => arr[k].min(x),
                            El::Late => arr[k].max(x),
                        };
                    }
                }
            }
            if any {
                out.push((node, arr));
            }
        }
        Ok(out)
    })?;
    Ok(parts.concat())
}

/// A value of the four kinds in the output, null where there is none.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct ArrOut {
    /// The earliest early arrival for the rising edge at the pin, in ps.
    pub early_rise: Option<f64>,
    /// The earliest early arrival for the falling edge.
    pub early_fall: Option<f64>,
    /// The latest late arrival for the rising edge.
    pub late_rise: Option<f64>,
    /// The latest late arrival for the falling edge.
    pub late_fall: Option<f64>,
}

fn finite(x: f32) -> Option<f64> {
    x.is_finite().then(|| f64::from(x) + 0.0)
}

fn arr_out(a: [f32; 4]) -> ArrOut {
    ArrOut {
        early_rise: finite(a[0]),
        early_fall: finite(a[1]),
        late_rise: finite(a[2]),
        late_fall: finite(a[3]),
    }
}

/// The counts and the arrival range of a subtree.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct AggOut {
    /// Sinks below the node.
    pub sinks: u32,
    /// Buffers below the node, the node included.
    pub buffers: u32,
    /// Inverters below the node, the node included.
    pub inverters: u32,
    /// Clock gates below the node, the node included.
    pub gates: u32,
    /// The smallest sink arrival of each kind.
    pub min: ArrOut,
    /// The largest sink arrival of each kind.
    pub max: ArrOut,
    /// The box of the nodes of the subtree, `[x0, y0, x1, y1]` in DBU.
    pub bbox: [i32; 4],
}

/// `ticks` quantiles of the arrivals of the direct sinks of a driver, per kind, in ps: the values
/// at the middle of k equal shares of the sorted arrivals, or all of them when there are fewer.
/// They are quantiles, not individual sinks.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct TicksOut {
    /// The direct sinks the quantiles are taken over.
    pub sinks: u32,
    /// Quantiles of the early arrival, rising edge at the pin.
    pub early_rise: Vec<f64>,
    /// Quantiles of the early arrival, falling edge.
    pub early_fall: Vec<f64>,
    /// Quantiles of the late arrival, rising edge.
    pub late_rise: Vec<f64>,
    /// Quantiles of the late arrival, falling edge.
    pub late_fall: Vec<f64>,
}

/// One node of the cut.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct CutNode {
    /// The number of the node in the network (the number in its tree for a cut of one tree).
    pub node: u32,
    /// The tree of the record the node is in.
    pub tree: u32,
    /// The number of the node in that tree.
    pub local: u32,
    /// The visible node above it; none for the root.
    pub parent: Option<u32>,
    /// `root`, `buffer`, `inverter` or `gate`.
    pub role: String,
    /// The repeaters and gates from the root to it, itself included.
    pub level: u32,
    /// Its place [x, y] in DBU.
    pub at: [i32; 2],
    /// The clock pin or port by its flat name; for a clock gate the input pin.
    pub pin: Option<String>,
    /// For a clock gate, its output pin: the root of the tree below it (the gate is one node).
    pub out_pin: Option<String>,
    /// For a clock gate, the arrival at its output pin.
    pub out_arrival: Option<ArrOut>,
    /// The library cell of its instance.
    pub cell: Option<String>,
    /// The name of its instance (a clock gate: the gate), whole.
    pub instance: Option<String>,
    /// `open` (its children are in the cut), `collapsed` (it has children that are not), `driver`
    /// (its children are sinks, given as `ticks`) or `leaf` (it has none).
    pub state: String,
    /// The nodes directly below it, not counting Steiner points, sinks included.
    pub children: u32,
    /// The arrival at its pin, merged over the clocks; null without a propagated clock.
    pub arrival: Option<ArrOut>,
    /// The slew at its pin, same layout.
    pub slew: Option<ArrOut>,
    /// The subtree below it.
    pub agg: AggOut,
    /// The quantiles of its direct sinks; null without any.
    pub ticks: Option<TicksOut>,
}

/// A tree of a cut and where its nodes start.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct CutTree {
    /// The tree in the record.
    pub tree: u32,
    /// The network number of its node 0.
    pub offset: u32,
}

/// The cut of a tree or of a network.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct CutOut {
    /// The nodes of the tree or network, Steiner points and sinks included.
    pub total: u32,
    /// The trees of the cut in node order, each with the number of its node 0.
    pub trees: Vec<CutTree>,
    /// The visible nodes, parent before child.
    pub nodes: Vec<CutNode>,
    /// The nodes the request opened (`expand` and their ancestors) are more than `budget`: they are
    /// all shown, and nothing else is opened.
    pub over_budget: bool,
}

/// The nodes directly below `n`, found through Steiner points.
fn kids(t: &Tree, n: u32) -> Vec<u32> {
    let mut out = Vec::new();
    let mut stack: Vec<u32> = t.children(n).rev().collect();
    while let Some(c) = stack.pop() {
        if t.role(c) == Role::Steiner {
            stack.extend(t.children(c).rev());
        } else {
            out.push(c);
        }
    }
    out
}

/// The trees of a cut and how they hang together: one tree, or the trees of a network (see
/// `network`). A node of a cut is `(tree index in the shape, node in the tree)`; its number in the
/// cut is the offset of its tree plus its node.
pub struct Shape {
    /// The trees, in network order.
    pub trees: Vec<std::sync::Arc<Tree>>,
    /// The record number of each tree.
    pub ids: Vec<u32>,
    /// The cut number of node 0 of each tree.
    pub off: Vec<u32>,
    /// The tree below the gate node `(tree, node)`.
    below: std::collections::BTreeMap<(usize, u32), usize>,
    /// The gate node above each tree.
    above: Vec<Option<(usize, u32)>>,
}

impl Shape {
    /// The tree `k` alone.
    #[must_use]
    pub fn single(rec: &ClockTreeRecord, k: u32) -> Shape {
        Shape::of(std::sync::Arc::clone(&rec.trees()[k as usize]), k)
    }

    /// The tree `tree`, which is tree `k` of its record.
    #[must_use]
    pub fn of(tree: std::sync::Arc<Tree>, k: u32) -> Shape {
        Shape {
            trees: vec![tree],
            ids: vec![k],
            off: vec![0],
            below: std::collections::BTreeMap::new(),
            above: vec![None],
        }
    }

    /// The network of tree `k`.
    #[must_use]
    pub fn network(rec: &ClockTreeRecord, nets: &super::network::Networks, k: u32) -> Shape {
        let ids: Vec<u32> = nets.trees_of(k).to_vec();
        let at = |t: u32| ids.iter().position(|&x| x == t);
        let mut below = std::collections::BTreeMap::new();
        let mut above = vec![None; ids.len()];
        // Only the gates of the trees of this network, not of the record.
        for (pi, &p) in ids.iter().enumerate() {
            for (&(_, g), &c) in nets.below.range((p, 0)..=(p, u32::MAX)) {
                if let Some(ci) = at(c) {
                    below.insert((pi, g), ci);
                    above[ci] = Some((pi, g));
                }
            }
        }
        Shape {
            trees: ids
                .iter()
                .map(|&t| std::sync::Arc::clone(&rec.trees()[t as usize]))
                .collect(),
            off: ids.iter().map(|&t| nets.offset[t as usize]).collect(),
            ids,
            below,
            above,
        }
    }

    /// The nodes of the cut.
    #[must_use]
    pub fn total(&self) -> u32 {
        self.trees
            .iter()
            .map(|t| t.len())
            .fold(0, u32::saturating_add)
    }

    /// The number of node `n` of tree `ti` in the cut.
    #[must_use]
    pub fn gid(&self, ti: usize, n: u32) -> u32 {
        self.off[ti] + n
    }

    /// The tree index and node of the cut number `g`.
    #[must_use]
    pub fn locate(&self, g: u32) -> Option<(usize, u32)> {
        let ti = self.off.partition_point(|&o| o <= g).checked_sub(1)?;
        let n = g - self.off[ti];
        (n < self.trees[ti].len()).then_some((ti, n))
    }

    /// The nodes directly below a node, through Steiner points. A clock gate is one node: the
    /// nodes below the root of the tree under it (its output pin) are below the gate.
    fn kids(&self, ti: usize, n: u32) -> Vec<(usize, u32)> {
        let mut out: Vec<(usize, u32)> = kids(&self.trees[ti], n)
            .into_iter()
            .map(|c| (ti, c))
            .collect();
        if let Some(&tj) = self.below.get(&(ti, n)) {
            out.extend(kids(&self.trees[tj], 0).into_iter().map(|c| (tj, c)));
        }
        out
    }

    /// The tree below the gate node `(ti, n)` and its root, the output pin of the gate.
    fn gate_out(&self, ti: usize, n: u32) -> Option<(usize, u32)> {
        self.below.get(&(ti, n)).map(|&tj| (tj, 0))
    }

    /// The node above, Steiner points included; the root of a tree below a gate has the gate.
    fn parent(&self, ti: usize, n: u32) -> Option<(usize, u32)> {
        if n == 0 {
            self.above[ti]
        } else {
            self.trees[ti].parent(n).map(|p| (ti, p))
        }
    }
}

/// A visible node of a cut.
#[derive(Clone, Copy, Debug)]
pub struct VNode {
    /// The tree (index in the shape) and the node in it.
    pub ti: usize,
    /// The node in its tree.
    pub node: u32,
    /// The visible node above it, by cut number.
    pub parent: Option<u32>,
    /// Its children are in the cut.
    pub open: bool,
}

/// The visible nodes of a cut.
pub struct Visible {
    /// The nodes, level by level, parent before child.
    pub nodes: Vec<VNode>,
    /// The nodes the request asked to open, with their ancestors, are more than the budget.
    pub over_budget: bool,
    /// The nodes shown with those the request asked to open are more than [`MAX_BUDGET`]: the walk stopped, and
    /// the cut is refused (a reply of that many nodes does not fit the limit of a reply).
    pub refused: bool,
}

/// The nodes of the cut `p` of `sh`. The cut opens level by level: a level opens as a whole while
/// the nodes visible then are no more than the budget, so the same depth is open everywhere
/// and no node is open for being early in a queue. A node of `expand` and every ancestor of it is
/// open whatever the budget (what the user opened stays reachable); the budget trims only what
/// opens by itself, and a node of `collapse` that is not such an ancestor stays closed.
#[must_use]
pub fn visible(sh: &Shape, p: &CutParams) -> Visible {
    let budget = p.budget.unwrap_or(DEFAULT_BUDGET).clamp(1, MAX_BUDGET) as usize;
    let collapse: BTreeSet<u32> = p.collapse.iter().copied().collect();
    let mut forced: BTreeSet<u32> = BTreeSet::new();
    for &e in &p.expand {
        let mut at = sh.locate(e);
        while let Some((ti, n)) = at {
            if !forced.insert(sh.gid(ti, n)) {
                break;
            }
            at = sh.parent(ti, n);
        }
    }
    let mut out = vec![VNode {
        ti: 0,
        node: 0,
        parent: None,
        open: false,
    }];
    // The nodes visible because the request opened a node: the root and the children of every
    // forced node. Only these count for `over_budget`; the nodes that open by themselves never do.
    let mut forced_visible = 1usize;
    let mut refused = false;
    let mut auto = true;
    let mut frontier: Vec<usize> = vec![0];
    while !frontier.is_empty() {
        // Sinks are never nodes of the diagram; a node with only sinks is a driver.
        let below: Vec<Vec<(usize, u32)>> = frontier
            .iter()
            .map(|&i| {
                sh.kids(out[i].ti, out[i].node)
                    .into_iter()
                    .filter(|&(tj, c)| sh.trees[tj].role(c) != Role::Sink)
                    .collect()
            })
            .collect();
        let gids: Vec<u32> = frontier
            .iter()
            .map(|&i| sh.gid(out[i].ti, out[i].node))
            .collect();
        let (mut by_force, mut by_budget) = (0usize, 0usize);
        for (g, b) in gids.iter().zip(&below) {
            if forced.contains(g) {
                by_force += b.len();
            } else if !collapse.contains(g) {
                by_budget += b.len();
            }
        }
        if auto && out.len() + by_force + by_budget > budget {
            auto = false;
        }
        let mut next = Vec::new();
        for ((&i, &g), b) in frontier.iter().zip(&gids).zip(&below) {
            if b.is_empty() {
                continue;
            }
            let is_forced = forced.contains(&g);
            if !(is_forced || (auto && !collapse.contains(&g))) {
                continue;
            }
            // One bound for the whole cut: what opens by itself stops at the budget (at most
            // MAX_BUDGET), and what the request opens is refused past MAX_BUDGET in all.
            if is_forced && out.len() + b.len() > MAX_BUDGET as usize {
                refused = true;
                break;
            }
            out[i].open = true;
            if is_forced {
                forced_visible += b.len();
            }
            for &(tj, c) in b {
                out.push(VNode {
                    ti: tj,
                    node: c,
                    parent: Some(g),
                    open: false,
                });
                next.push(out.len() - 1);
            }
        }
        if refused {
            break;
        }
        frontier = next;
    }
    Visible {
        nodes: out,
        over_budget: forced_visible > budget,
        refused,
    }
}

/// The ticks of the values `v` (NaN left out): all of them when there are `k` or fewer, else `k`
/// quantiles at `i / (k - 1)` of the sorted values, so the first tick is the smallest value and the
/// last the largest, and the spread of the ticks is the spread of the sinks.
fn quantiles(mut v: Vec<f32>, k: usize) -> Vec<f64> {
    v.retain(|x| x.is_finite());
    v.sort_by(f32::total_cmp);
    if v.len() <= k {
        return v.into_iter().map(|x| f64::from(x) + 0.0).collect();
    }
    (0..k)
        .map(|i| f64::from(v[i * (v.len() - 1) / (k - 1)]) + 0.0)
        .collect()
}

/// [`quantiles`] for the tests.
#[cfg(test)]
pub(super) fn quantiles_for_test(v: Vec<f32>, k: usize) -> Vec<f64> {
    quantiles(v, k)
}

/// What the cut reads for its visible nodes, one entry for each of [`visible`] in order.
pub struct Reads {
    /// The clock at the pin of the node (`Timer::clock_pin_times`), none without one.
    pub times: Vec<Option<PinClockTimes>>,
    /// The name of the pin or port.
    pub name: Vec<Option<String>>,
    /// The library cell of the pin's instance.
    pub cell: Vec<Option<String>>,
    /// The name of the instance of the pin.
    pub instance: Vec<Option<String>>,
    /// For a clock gate, the output pin (the root of the tree below it) by name.
    pub out_name: Vec<Option<String>>,
    /// For a clock gate, the clock at its output pin.
    pub out_times: Vec<Option<PinClockTimes>>,
}

/// The shape of a cut with the aggregates of its trees, composed through the gates: the
/// aggregate of a node counts the trees below the gates under it. Each tree has its own
/// aggregates (made once per timer); a gate adds the aggregate of the root of the tree below it to
/// itself and to every node above it in its tree (a walk up from each gate, the depth of the
/// tree): the nodes above the gates of a tree are visited once, from the highest number down, so
/// the cost is the nodes above the gates and not their number times the depth.
pub struct Net {
    /// The trees.
    pub sh: Shape,
    aggs: Vec<std::sync::Arc<TreeAgg>>,
    extra: Vec<std::collections::HashMap<u32, Agg>>,
}

impl Net {
    /// The net of `sh` over the aggregates of its trees.
    #[must_use]
    pub fn new(sh: Shape, aggs: Vec<std::sync::Arc<TreeAgg>>) -> Net {
        let n = sh.trees.len();
        let mut extra: Vec<std::collections::HashMap<u32, Agg>> =
            (0..n).map(|_| std::collections::HashMap::new()).collect();
        // Depth of each tree below the root: the deepest first.
        let depth = |mut t: usize| {
            let mut d = 0;
            while let Some((p, _)) = sh.above[t] {
                d += 1;
                t = p;
                if d > n {
                    break;
                }
            }
            d
        };
        let mut order: Vec<usize> = (0..n).collect();
        order.sort_by_key(|&t| std::cmp::Reverse(depth(t)));
        let mut net = Net {
            sh,
            aggs,
            extra: Vec::new(),
        };
        for ti in order {
            // What hangs below each gate of this tree, then one pass over the nodes above the
            // gates from the highest node number down (a child has a higher number than its
            // parent): every node above a gate is visited once, whatever the number of gates.
            let mut work: std::collections::BTreeMap<u32, Agg> = std::collections::BTreeMap::new();
            for (&(_, g), &tj) in net.sh.below.range((ti, 0)..=(ti, u32::MAX)) {
                let mut add = *net.aggs[tj].agg(0);
                if let Some(e) = extra[tj].get(&0) {
                    add.merge(e);
                }
                work.entry(g).and_modify(|e| e.merge(&add)).or_insert(add);
            }
            while let Some((x, a)) = work.pop_last() {
                if let Some(p) = net.sh.trees[ti].parent(x) {
                    work.entry(p).and_modify(|e| e.merge(&a)).or_insert(a);
                }
                extra[ti].insert(x, a);
            }
        }
        net.extra = extra;
        net
    }

    /// The aggregate of node `n` of tree `ti` with the trees below its gates.
    fn agg_at(&self, ti: usize, n: u32) -> Agg {
        let mut a = *self.aggs[ti].agg(n);
        if let Some(e) = self.extra[ti].get(&n) {
            a.merge(e);
        }
        a
    }
}

/// The cut of `net` for `p`: `vis` is [`visible`] of its shape and `p`, and `r` holds what the
/// timer and the design say of its nodes.
#[must_use]
#[allow(
    clippy::many_single_char_names,
    reason = "p the params, v a visible node, t its tree, n its node, g its number, a its aggregate"
)]
pub fn cut(net: &Net, p: &CutParams, vis: &Visible, r: &Reads) -> CutOut {
    let sh = &net.sh;
    let over_budget = vis.over_budget;
    let ticks = p.ticks.unwrap_or(DEFAULT_TICKS).clamp(2, MAX_TICKS) as usize;
    let mut level: std::collections::BTreeMap<u32, u32> = std::collections::BTreeMap::new();
    let mut nodes = Vec::with_capacity(vis.nodes.len());
    for (i, v) in vis.nodes.iter().enumerate() {
        let (ti, n) = (v.ti, v.node);
        let t = &sh.trees[ti];
        let g = sh.gid(ti, n);
        let own = u32::from(matches!(
            t.role(n),
            Role::Buffer | Role::Inverter | Role::Gate
        ));
        let lv = v.parent.map_or(0, |p| level[&p]) + own;
        level.insert(g, lv);
        let pin_times = r.times[i];
        let ek = sh.kids(ti, n);
        let direct: Vec<(usize, u32)> = ek
            .iter()
            .copied()
            .filter(|&(tj, c)| sh.trees[tj].role(c) == Role::Sink)
            .collect();
        let state = if v.open {
            "open"
        } else if ek.is_empty() {
            "leaf"
        } else if ek.len() == direct.len() {
            "driver"
        } else {
            "collapsed"
        };
        let tk = (!direct.is_empty()).then(|| {
            let col = |k: usize| -> Vec<f32> {
                direct
                    .iter()
                    .map(|&(tj, c)| net.aggs[tj].arr[c as usize][k])
                    .collect()
            };
            TicksOut {
                sinks: u32::try_from(direct.len()).unwrap_or(u32::MAX),
                early_rise: quantiles(col(0), ticks),
                early_fall: quantiles(col(1), ticks),
                late_rise: quantiles(col(2), ticks),
                late_fall: quantiles(col(3), ticks),
            }
        });
        let a = net.agg_at(ti, n);
        let by_kind = |f: &dyn Fn(El, Rf) -> f64| ArrOut {
            early_rise: Some(f(El::Early, Rf::Rise)).filter(|x| x.is_finite()),
            early_fall: Some(f(El::Early, Rf::Fall)).filter(|x| x.is_finite()),
            late_rise: Some(f(El::Late, Rf::Rise)).filter(|x| x.is_finite()),
            late_fall: Some(f(El::Late, Rf::Fall)).filter(|x| x.is_finite()),
        };
        let role = t.role(n).name();
        nodes.push(CutNode {
            node: g,
            tree: sh.ids[ti],
            local: n,
            parent: v.parent,
            role: role.to_owned(),
            level: lv,
            at: [t.at(n).x, t.at(n).y],
            pin: r.name[i].clone(),
            out_pin: r.out_name[i].clone(),
            out_arrival: r.out_times[i]
                .as_ref()
                .map(|x| by_kind(&|el, rf| x.latency[el.idx()][rf.idx()])),
            cell: r.cell[i].clone(),
            instance: r.instance[i].clone(),
            state: state.to_owned(),
            children: u32::try_from(ek.len()).unwrap_or(u32::MAX),
            arrival: pin_times
                .as_ref()
                .map(|x| by_kind(&|el, rf| x.latency[el.idx()][rf.idx()])),
            slew: pin_times
                .as_ref()
                .map(|x| by_kind(&|el, rf| x.slew[el.idx()][rf.idx()])),
            agg: AggOut {
                sinks: a.sinks,
                buffers: a.buffers,
                inverters: a.inverters,
                gates: a.gates,
                min: arr_out(a.min),
                max: arr_out(a.max),
                bbox: a.bbox,
            },
            ticks: tk,
        });
    }
    CutOut {
        total: sh.total(),
        trees: sh
            .ids
            .iter()
            .zip(&sh.off)
            .map(|(&tree, &offset)| CutTree { tree, offset })
            .collect(),
        nodes,
        over_budget,
    }
}

/// The aggregates of one tree from the timer: the arrival of its register sinks (the latency of
/// the register entries at their pins) and of its other pins (the merged clock at the pin), then
/// the bottom-up fold. Parallel in units of [`UNIT`] nodes; the one serial step is the timer's own
/// update.
///
/// # Errors
/// The errors of the timer and of the parallel map.
pub(crate) fn build_agg(
    t: &mut sc_timing::Timer,
    tree: &std::sync::Arc<Tree>,
    job: &craft_kernel::Job,
) -> Result<TreeAgg, Diagnostic> {
    let trees = [std::sync::Arc::clone(tree)];
    let pins = super::sink_pins(&*t, &trees, None)?;
    // Only the sink pins of this tree: the cost is the tree, not the design.
    let mut verts: Vec<VertexId> = pins.iter().map(|p| p.1).collect();
    verts.sort_unstable();
    verts.dedup();
    let sinks = crate::timing::clocks::latency_at(
        &mut *t,
        sc_timing::Scenario(0),
        Some(&verts),
        false,
        job,
    )?
    .0;
    let clocks: Vec<ClockId> = tree
        .meta()
        .clocks
        .iter()
        .filter_map(|n| super::ClockQuery::clock_id(&*t, n))
        .collect();
    let mut arr = sink_arrivals(&pins, &sinks, &clocks)?;
    // The pins that are not register sinks.
    let starts: Vec<u32> = (0..tree.len()).step_by(UNIT as usize).collect();
    let found = craft_kernel::try_map(&starts, |_, &lo| {
        Ok((lo..tree.len().min(lo + UNIT))
            .filter(|&i| !matches!(tree.role(i), Role::Sink | Role::Steiner))
            .filter_map(|i| super::ClockQuery::obj_vertex(&*t, tree.obj(i)).map(|v| (i, v)))
            .collect::<Vec<_>>())
    })?;
    let nodes: Vec<(u32, VertexId)> = found.concat();
    let verts: Vec<VertexId> = nodes.iter().map(|x| x.1).collect();
    let times = t.clock_pin_times(sc_timing::Scenario(0), &verts, job)?;
    for (&(node, _), x) in nodes.iter().zip(times) {
        if let Some(x) = x {
            let mut a = [f32::NAN; 4];
            for (el, rf) in [
                (El::Early, Rf::Rise),
                (El::Early, Rf::Fall),
                (El::Late, Rf::Rise),
                (El::Late, Rf::Fall),
            ] {
                #[allow(clippy::cast_possible_truncation, reason = "ps at f32 precision")]
                {
                    a[kind(el, rf)] = x.latency[el.idx()][rf.idx()] as f32;
                }
            }
            arr.push((node, a));
        }
    }
    Ok(TreeAgg::build(tree, arr))
}

/// The aggregates of tree `k` for the timer `t`; on a served view they are kept in the model of
/// the view.
fn aggregates(
    ctx: &mut Ctx,
    t: &mut crate::timing::TimerRef,
    rec: &ClockTreeRecord,
    k: u32,
) -> Result<std::sync::Arc<TreeAgg>, Diagnostic> {
    let tree = std::sync::Arc::clone(&rec.trees()[k as usize]);
    let job = ctx.env.job.clone();
    match crate::timing::served_model(ctx) {
        Some(m) => m.cached(&format!("ctree-agg-{k}"), || {
            build_agg(&mut *t, &tree, &job)
        }),
        None => build_agg(&mut *t, &tree, &job).map(std::sync::Arc::new),
    }
}

/// Refuses a request that has a value out of range instead of changing it: `budget` outside
/// 1 to [`MAX_BUDGET`] and `ticks` outside 2 to [`MAX_TICKS`] are `CTR0308`, a node of `expand`
/// or `collapse` that the tree or network does not have is `CTR0307`.
fn validate(total: u32, k: u32, p: &CutParams, network: bool) -> Result<(), Diagnostic> {
    if let Some(b) = p.budget
        && !(1..=MAX_BUDGET).contains(&b)
    {
        return Err(Diagnostic::new(
            sc_ctree::codes::REPORT_PARAM,
            format!("`budget` is {b}, not from 1 to {MAX_BUDGET}"),
        ));
    }
    if let Some(n) = p.ticks
        && !(2..=MAX_TICKS).contains(&n)
    {
        return Err(Diagnostic::new(
            sc_ctree::codes::REPORT_PARAM,
            format!("`ticks` is {n}, not from 2 to {MAX_TICKS}"),
        ));
    }
    for (what, list) in [("expand", &p.expand), ("collapse", &p.collapse)] {
        if let Some(n) = list.iter().find(|&&n| n >= total) {
            return Err(Diagnostic::new(
                sc_ctree::codes::REPORT_SCOPE,
                format!(
                    "`{what}` has node {n}, but {} {k} has {} nodes",
                    if network {
                        "the network of tree"
                    } else {
                        "tree"
                    },
                    total
                ),
            ));
        }
    }
    Ok(())
}

/// The cache of the networks: the one of the served view, kept in its timer model, or one for the
/// call.
///
/// # Errors
/// The error of the cache of the model.
pub(super) fn net_cache(ctx: &Ctx) -> Result<std::sync::Arc<super::network::NetCache>, Diagnostic> {
    match crate::timing::served_model(ctx) {
        Some(m) => m.cached("ctree-netcache", || Ok(super::network::NetCache::default())),
        None => Ok(std::sync::Arc::new(super::network::NetCache::default())),
    }
}

/// The error of an `expand` that opens more than [`MAX_BUDGET`] nodes.
pub(super) fn refusal() -> Diagnostic {
    Diagnostic::new(
        sc_ctree::codes::REPORT_PARAM,
        format!(
            "`expand` opens more nodes than a cut can show (more than {MAX_BUDGET} with those already shown): open fewer, or close nodes with `collapse`"
        ),
    )
}

/// `cts.report` with `cut`: the cut of tree `k`, or of its network.
///
/// # Errors
/// `CTR0201` without a live record, `CTR0307` for a tree that is not there, and the errors of the
/// timer.
pub(super) fn run(
    ctx: &mut Ctx,
    rec: &ClockTreeRecord,
    k: u32,
    p: &CutParams,
    network: bool,
) -> Result<CutOut, Diagnostic> {
    if rec.is_live() {
        sc_ctree::report::scoped_tree(rec, k)?;
    }
    sc_ctree::report::require_live(rec)?;
    let cache = net_cache(ctx)?;
    let nets = network.then(|| cache.networks(rec));
    let (total, ids) = match &nets {
        Some(n) => (n.total(rec, k), n.trees_of(k).to_vec()),
        None => (rec.trees()[k as usize].len(), vec![k]),
    };
    validate(total, k, p, network)?;
    let snap = ctx.db.snapshot();
    let mut t = crate::timing::timer(ctx)?;
    let net = match &nets {
        // The composed net of the network is made once per timer.
        Some(n) => cache.net(n.root_of(k), || {
            let mut aggs = Vec::with_capacity(ids.len());
            for &id in &ids {
                aggs.push(aggregates(ctx, &mut t, rec, id)?);
            }
            Ok(Net::new(Shape::network(rec, n, k), aggs))
        })?,
        None => std::sync::Arc::new(Net::new(
            Shape::single(rec, k),
            vec![aggregates(ctx, &mut t, rec, k)?],
        )),
    };
    let vis = visible(&net.sh, p);
    if vis.refused {
        return Err(refusal());
    }
    ctx.env.job.charge(vis.nodes.len() as u64)?;
    let objs: Vec<Obj> = vis
        .nodes
        .iter()
        .map(|v| net.sh.trees[v.ti].obj(v.node))
        .collect();
    let verts: Vec<Option<VertexId>> = objs
        .iter()
        .map(|&o| super::ClockQuery::obj_vertex(&*t, o))
        .collect();
    let asked: Vec<VertexId> = verts.iter().flatten().copied().collect();
    let got = t.clock_pin_times(sc_timing::Scenario(0), &asked, &ctx.env.job)?;
    let mut got = got.into_iter();
    let times: Vec<Option<PinClockTimes>> = verts
        .iter()
        .map(|v| v.and_then(|_| got.next()).flatten())
        .collect();
    let name = verts.iter().map(|v| v.map(|v| t.name(v))).collect();
    // A clock gate is one node with two pins: the output is the root of the tree below it.
    let outs: Vec<Option<Obj>> = vis
        .nodes
        .iter()
        .map(|v| {
            net.sh
                .gate_out(v.ti, v.node)
                .map(|(tj, c)| net.sh.trees[tj].obj(c))
        })
        .collect();
    let out_verts: Vec<Option<VertexId>> = outs
        .iter()
        .map(|o| o.and_then(|o| super::ClockQuery::obj_vertex(&*t, o)))
        .collect();
    let out_asked: Vec<VertexId> = out_verts.iter().flatten().copied().collect();
    let out_got = t.clock_pin_times(sc_timing::Scenario(0), &out_asked, &ctx.env.job)?;
    let mut out_got = out_got.into_iter();
    let out_times: Vec<Option<PinClockTimes>> = out_verts
        .iter()
        .map(|v| v.and_then(|_| out_got.next()).flatten())
        .collect();
    let instance = objs
        .iter()
        .map(|&o| sc_ctree::netlist::instance_name(&snap.design, o))
        .collect();
    let out_name = out_verts.iter().map(|v| v.map(|v| t.name(v))).collect();
    let cell = objs
        .iter()
        .map(|&o| sc_cmd_view::inspect::ctree::cell_of(&snap.design, o))
        .collect();
    Ok(cut(
        &net,
        p,
        &vis,
        &Reads {
            times,
            name,
            cell,
            instance,
            out_name,
            out_times,
        },
    ))
}
