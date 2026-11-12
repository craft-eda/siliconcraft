//! The cut of a clock tree for the timing diagram: the nodes that are visible, each with its
//! arrival, and for what is not visible the aggregates of its subtree.
//!
//! Aggregates. [`TreeAgg`] holds, for every node, the counts of its subtree (sinks, buffers,
//! inverters, gates) and the smallest and largest sink arrival for early and late, rising and
//! falling edge at the pin. It is made once per timer, bottom-up and by depth: the record is
//! breadth-first, so the nodes of a depth are one run and a node reads its children in the run
//! below. The units of a depth run in parallel, so the aggregates do not depend on the thread
//! count. A served view keeps them in its timer model (`TimerModel::cached`), so they live and die
//! with the timer and its knobs; a session builds them for the call. Memory: 48 bytes per node
//! and 16 per sink.
//!
//! The cut. It starts at the root and opens nodes breadth-first until `budget` nodes are visible;
//! `expand` opens a node whatever the budget and `collapse` keeps one closed. A node whose children
//! are sinks is a driver: it is not opened, and its sinks are `ticks` quantiles of their arrivals
//! (k values per kind, never the sinks themselves). Steiner points are not nodes of the diagram:
//! a node's children are found through them. The cost of a cut is the visible nodes (one read of
//! the timer for their pins), plus the direct sinks of the drivers it shows; with the cached
//! aggregates it never visits the tree.

use std::collections::{BTreeSet, VecDeque};

use sc_api::diag::Diagnostic;
use sc_ctree::record::{Role, Tree};
use sc_ctree::{ClockTreeRecord, Obj};
use sc_kernel::Ctx;
use sc_timing::skew::{PinClockTimes, SinkKind, SinkLatency};
use sc_timing::{ClockId, El, Rf, VertexId};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// The default number of visible nodes of a cut.
pub const DEFAULT_BUDGET: u32 = 200;
/// The most visible nodes of a cut.
pub const MAX_BUDGET: u32 = 5000;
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
}

impl Agg {
    fn own(role: Role, sink: [f32; 4]) -> Agg {
        let mut a = Agg {
            sinks: 0,
            buffers: 0,
            inverters: 0,
            gates: 0,
            min: [f32::INFINITY; 4],
            max: [f32::NEG_INFINITY; 4],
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
    }
}

/// The aggregates of every node of one tree and the arrival of every sink.
#[derive(Debug)]
pub struct TreeAgg {
    aggs: Vec<Agg>,
    sink: Vec<[f32; 4]>,
}

impl TreeAgg {
    /// The aggregates of the nodes, built bottom-up by depth (see the module comment) from the
    /// arrival of each sink node `(node, [early rise, early fall, late rise, late fall])`.
    ///
    /// # Errors
    /// The error of the parallel map.
    pub fn build(t: &Tree, sink_arr: &[(u32, [f32; 4])]) -> Result<TreeAgg, Diagnostic> {
        let n = t.len() as usize;
        let mut sink = vec![[f32::NAN; 4]; n];
        for &(node, a) in sink_arr {
            sink[node as usize] = a;
        }
        let ranges = sc_ctree::report::depth_ranges(t, 0);
        let mut by_depth: Vec<Vec<Agg>> = vec![Vec::new(); ranges.len()];
        for di in (0..ranges.len()).rev() {
            let r = &ranges[di];
            let next = by_depth.get(di + 1);
            let next_start = ranges.get(di + 1).map_or(0, |x| x.start);
            let units: Vec<std::ops::Range<u32>> = (r.start..r.end)
                .step_by(UNIT as usize)
                .map(|lo| lo..r.end.min(lo + UNIT))
                .collect();
            let parts = sc_kernel::try_map(&units, |_, u| {
                Ok(u.clone()
                    .map(|i| {
                        let mut a = Agg::own(t.role(i), sink[i as usize]);
                        if let Some(next) = next {
                            for c in t.children(i) {
                                a.merge(&next[(c - next_start) as usize]);
                            }
                        }
                        a
                    })
                    .collect::<Vec<_>>())
            })?;
            by_depth[di] = parts.concat();
        }
        Ok(TreeAgg {
            aggs: by_depth.concat(),
            sink,
        })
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
    let parts = sc_kernel::try_map(&starts, |_, &lo| {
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
    /// The number of the node in the tree.
    pub node: u32,
    /// The visible node above it; none for the root.
    pub parent: Option<u32>,
    /// `root`, `buffer`, `inverter` or `gate`.
    pub role: String,
    /// The repeaters and gates from the root to it, itself included.
    pub level: u32,
    /// The clock pin or port by its flat name.
    pub pin: Option<String>,
    /// The library cell of its instance.
    pub cell: Option<String>,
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

/// The cut of a tree.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct CutOut {
    /// The nodes of the tree, Steiner points and sinks included.
    pub total: u32,
    /// The visible nodes, parent before child.
    pub nodes: Vec<CutNode>,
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

/// The nodes of the cut `p` of `t`, in order, with the parent of each (a node of the cut) and
/// whether it is open.
pub fn visible(t: &Tree, p: &CutParams) -> Vec<(u32, Option<u32>, bool)> {
    let budget = p.budget.unwrap_or(DEFAULT_BUDGET).clamp(1, MAX_BUDGET) as usize;
    let expand: BTreeSet<u32> = p.expand.iter().copied().collect();
    let collapse: BTreeSet<u32> = p.collapse.iter().copied().collect();
    let mut out: Vec<(u32, Option<u32>, bool)> = vec![(0, None, false)];
    let mut queue: VecDeque<usize> = VecDeque::from([0]);
    while let Some(at) = queue.pop_front() {
        let n = out[at].0;
        // Sinks are never nodes of the diagram; a node with only sinks is a driver.
        let below: Vec<u32> = kids(t, n)
            .into_iter()
            .filter(|&c| t.role(c) != Role::Sink)
            .collect();
        if below.is_empty() {
            continue;
        }
        let open = expand.contains(&n) || (!collapse.contains(&n) && out.len() < budget);
        if !open {
            continue;
        }
        out[at].2 = true;
        for c in below {
            out.push((c, Some(n), false));
            queue.push_back(out.len() - 1);
        }
    }
    out
}

/// The quantile ticks of the values `v` (NaN left out): `k` values or all.
fn quantiles(mut v: Vec<f32>, k: usize) -> Vec<f64> {
    v.retain(|x| x.is_finite());
    v.sort_by(f32::total_cmp);
    if v.len() <= k {
        return v.into_iter().map(|x| f64::from(x) + 0.0).collect();
    }
    (0..k)
        .map(|i| f64::from(v[((2 * i + 1) * v.len() / (2 * k)).min(v.len() - 1)]) + 0.0)
        .collect()
}

/// What the cut reads for its visible nodes, one entry for each of [`visible`] in order.
pub struct Reads {
    /// The clock at the pin of the node (`Timer::clock_pin_times`), none without one.
    pub times: Vec<Option<PinClockTimes>>,
    /// The name of the pin or port.
    pub name: Vec<Option<String>>,
    /// The library cell of the pin's instance.
    pub cell: Vec<Option<String>>,
}

/// The cut of `t` for `p` from the aggregates `agg`: `vis` is [`visible`] of `t` and `p`, and `r`
/// holds what the timer and the design say of its nodes.
#[must_use]
pub fn cut(
    t: &Tree,
    agg: &TreeAgg,
    p: &CutParams,
    vis: &[(u32, Option<u32>, bool)],
    r: &Reads,
) -> CutOut {
    let ticks = p.ticks.unwrap_or(DEFAULT_TICKS).clamp(1, MAX_TICKS) as usize;
    let mut level: std::collections::BTreeMap<u32, u32> = std::collections::BTreeMap::new();
    let mut nodes = Vec::with_capacity(vis.len());
    for (i, &(n, parent, open)) in vis.iter().enumerate() {
        let own = u32::from(matches!(
            t.role(n),
            Role::Buffer | Role::Inverter | Role::Gate
        ));
        let lv = parent.map_or(0, |p| level[&p]) + own;
        level.insert(n, lv);
        let pin_times = r.times[i];
        let ek = kids(t, n);
        let direct: Vec<u32> = ek
            .iter()
            .copied()
            .filter(|&c| t.role(c) == Role::Sink)
            .collect();
        let state = if open {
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
                direct.iter().map(|&c| agg.sink[c as usize][k]).collect()
            };
            TicksOut {
                sinks: u32::try_from(direct.len()).unwrap_or(u32::MAX),
                early_rise: quantiles(col(0), ticks),
                early_fall: quantiles(col(1), ticks),
                late_rise: quantiles(col(2), ticks),
                late_fall: quantiles(col(3), ticks),
            }
        });
        let a = &agg.aggs[n as usize];
        let by_kind = |f: &dyn Fn(El, Rf) -> f64| ArrOut {
            early_rise: Some(f(El::Early, Rf::Rise)).filter(|x| x.is_finite()),
            early_fall: Some(f(El::Early, Rf::Fall)).filter(|x| x.is_finite()),
            late_rise: Some(f(El::Late, Rf::Rise)).filter(|x| x.is_finite()),
            late_fall: Some(f(El::Late, Rf::Fall)).filter(|x| x.is_finite()),
        };
        nodes.push(CutNode {
            node: n,
            parent,
            role: t.role(n).name().to_owned(),
            level: lv,
            pin: r.name[i].clone(),
            cell: r.cell[i].clone(),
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
            },
            ticks: tk,
        });
    }
    CutOut {
        total: t.len(),
        nodes,
    }
}

/// The aggregates of tree `k` for the timer `t`: the sink arrivals of its register sinks and the
/// bottom-up fold. On a served view they are kept in the model of the view.
fn aggregates(
    ctx: &mut Ctx,
    t: &mut crate::timing::TimerRef,
    rec: &ClockTreeRecord,
    k: u32,
) -> Result<std::sync::Arc<TreeAgg>, Diagnostic> {
    let tree = std::sync::Arc::clone(&rec.trees()[k as usize]);
    let job = ctx.env.job.clone();
    let model = crate::timing::served_model(ctx);
    let mut build = || {
        let trees = [std::sync::Arc::clone(&tree)];
        let pins = super::sink_pins(&**t, &trees, None)?;
        let sinks = crate::timing::clocks::latency_at(&mut *t, None, false, &job)?.0;
        let clocks: Vec<ClockId> = tree
            .meta()
            .clocks
            .iter()
            .filter_map(|n| super::ClockQuery::clock_id(&**t, n))
            .collect();
        let arr = sink_arrivals(&pins, &sinks, &clocks)?;
        TreeAgg::build(&tree, &arr)
    };
    match model {
        Some(m) => m.cached(&format!("ctree-agg/{k}"), build),
        None => build().map(std::sync::Arc::new),
    }
}

/// `cts.report` with `cut`: the cut of tree `k`.
///
/// # Errors
/// `CTR0201` without a live record, `CTR0307` for a tree that is not there, and the errors of the
/// timer.
pub(super) fn run(
    ctx: &mut Ctx,
    rec: &ClockTreeRecord,
    k: u32,
    p: &CutParams,
) -> Result<CutOut, Diagnostic> {
    if rec.is_live() {
        sc_ctree::report::scoped_tree(rec, k)?;
    }
    sc_ctree::report::require_live(rec)?;
    let tree = std::sync::Arc::clone(&rec.trees()[k as usize]);
    let snap = ctx.db.snapshot();
    let mut t = crate::timing::timer(ctx)?;
    let agg = aggregates(ctx, &mut t, rec, k)?;
    let vis = visible(&tree, p);
    ctx.env.job.charge(vis.len() as u64)?;
    let objs: Vec<Obj> = vis.iter().map(|v| tree.obj(v.0)).collect();
    let verts: Vec<Option<VertexId>> = objs
        .iter()
        .map(|&o| super::ClockQuery::obj_vertex(&*t, o))
        .collect();
    let asked: Vec<VertexId> = verts.iter().flatten().copied().collect();
    let got = t.clock_pin_times(&asked, &ctx.env.job)?;
    let mut got = got.into_iter();
    let times: Vec<Option<PinClockTimes>> = verts
        .iter()
        .map(|v| v.and_then(|_| got.next()).flatten())
        .collect();
    let name = verts.iter().map(|v| v.map(|v| t.name(v))).collect();
    let cell = objs
        .iter()
        .map(|&o| crate::inspect::ctree::cell_of(&snap.design, o))
        .collect();
    Ok(cut(&tree, &agg, p, &vis, &Reads { times, name, cell }))
}
