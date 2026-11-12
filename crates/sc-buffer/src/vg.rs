//! Buffering of a net by dynamic programming over its Steiner tree, after \[@vanginneken90\].
//!
//! The tree is the Steiner tree of the entry and the terminals. Candidate positions are the
//! Steiner points and the points every `opt.buffer.dp_step_um` along the edges, counted from
//! the child end of an edge on an L-shaped path (horizontal first, from the child). Going
//! up the tree each position carries a set of solutions `(cap, required, cost)`: the open
//! capacitance of the unbuffered part below, the required time there, and the buffer area used.
//! A wire adds its capacitance and the Elmore delay of its resistance into the open
//! capacitance; a join adds the capacitances and takes the smaller required time; a buffer of
//! the library closes the open part into a stage. A solution is dropped when another one is no
//! worse in the numbers that the objective needs (below). Several buffer sizes are tried at every candidate, as in
//! \[@lillis96\].
//!
//! The limits are those of the cluster builder (`limit_share` times the cap, slew and fanout
//! limits; the gain target applies only to the stage at the entry of a repeater chain) and are checked per stage with the same `StageModel`: a buffer is allowed at a
//! candidate only when the stage it closes (the open sinks at the candidate) meets them, and a
//! solution at the entry only when the stage of the driver (or of the largest buffer, for a
//! repeater chain) does. The required time at a buffer input is the required time below minus
//! the buffer delay at its load from the model. The model's wire delay and the open
//! capacitance use the unit RC of the model; they are ours, not the paper's. The open
//! capacitance in the dominance test is the pin capacitance plus the capacitance of the tree
//! edges below, which is not the load the model computes by running its own tree on the stage.
//!
//! The dominance test (ours) compares what a later stage reads (the open capacitance, the pin
//! capacitance, the fanout and the smallest transition limit of the open sinks) and the number
//! of the objective: the required time in mode `full`, where the cost only breaks ties, the
//! cost otherwise, where the limits do not depend on the required time. For a lumped wire the
//! prune is then exact; with a wire model the open capacitance is that of the edges of this
//! tree, not the load the model computes for the stage, so the prune is a heuristic there.
//!
//! Objective, after the slew-constrained minimum-cost buffering of \[@hu07\]: least buffer area
//! among the solutions that meet the limits (ties: the larger required time); with
//! [`BuildKnobs::full`] the largest required time at the driver (ties: the lower area).
//!
//! Work: at every candidate each solution is tried with each buffer, and at every join the pairs
//! of solutions are merged, so the work grows with the candidates times the solutions kept
//! at each, and with the product of the sets at a join. [`Out::work`] counts them. Memory: the solutions of one node and the
//! decision arena of the net, by candidates and solutions of the net only.

use sc_api::diag::Diagnostic;
use sc_core::geom::Point;
use sc_steiner::{Lut, steiner};

use crate::stage::{BufferCell, BuildKnobs, DriverIn, StageEst, StageModel, StageSink, Term};

/// The most candidate points inside one edge.
pub const MAX_PER_EDGE: i64 = 1000;

/// No node.
pub const NONE: u32 = u32::MAX;

/// What drives the net.
#[derive(Clone, Copy, Debug)]
pub enum Source {
    /// The driver cell of the net, with its limits.
    Driver(DriverIn),
    /// One stage of the largest allowed buffer at the entry: a repeater chain whose top is
    /// checked again by the caller.
    Stage,
}

/// Loads that stay on the input net whatever the buffers do: the fixed port boundaries of a
/// segment. They count in the stage at the entry only.
#[derive(Clone, Debug)]
pub struct Extra {
    /// Where they are and their capacitance.
    pub sinks: Vec<StageSink>,
    /// Their fanout load.
    pub fanout: f64,
    /// The smallest transition limit of their pins in ps.
    pub mt: f64,
}

impl Default for Extra {
    fn default() -> Self {
        Extra {
            sinks: Vec::new(),
            fanout: 0.0,
            mt: f64::INFINITY,
        }
    }
}

/// A decision of the arena.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Node {
    /// The terminal with this index.
    Leaf(u32),
    /// Two solutions below one join.
    Join(u32, u32),
    /// A buffer `buf` (index into the buffer list) at `at`, closing the solution `child`;
    /// `q` is the required time at its input.
    Buf {
        /// Where the buffer is.
        at: Point,
        /// The buffer.
        buf: u32,
        /// The solution below.
        child: u32,
        /// The required time at its input in ps.
        q: f64,
    },
}

/// The result of one run.
#[derive(Clone, Debug, Default)]
pub struct Out {
    /// The best solution, `None` when no solution meets the limits.
    pub sol: Option<Solution>,
    /// The work units.
    pub work: u64,
    /// The candidate positions.
    pub candidates: u64,
}

/// A solution: the decisions and their numbers.
#[derive(Clone, Debug)]
pub struct Solution {
    /// The decisions.
    pub arena: Vec<Node>,
    /// The root decision.
    pub root: u32,
    /// The buffer area in um^2.
    pub cost: f64,
    /// The required time at the driver input in ps.
    pub q: f64,
}

impl Solution {
    /// The buffers of the solution, in the order of a depth-first walk: place and index into
    /// the buffer list.
    #[must_use]
    pub fn buffers(&self) -> Vec<(Point, u32)> {
        let mut out = Vec::new();
        let mut stack = vec![self.root];
        while let Some(n) = stack.pop() {
            match self.arena[n as usize] {
                Node::Leaf(_) => {}
                Node::Join(a, b) => {
                    stack.push(b);
                    stack.push(a);
                }
                Node::Buf { at, buf, child, .. } => {
                    out.push((at, buf));
                    stack.push(child);
                }
            }
        }
        out
    }
}

/// The Steiner tree of the entry (node 0) and the terminals (nodes `1..=n`, in order), then
/// the Steiner points.
#[derive(Clone, Debug)]
pub struct Shape {
    /// The places.
    pub nodes: Vec<Point>,
    /// The parent of each node, [`NONE`] for the root.
    pub parent: Vec<u32>,
    /// The children of each node, in tree order.
    pub children: Vec<Vec<u32>>,
    /// The nodes, children before parents.
    pub post: Vec<u32>,
    /// The number of terminals.
    pub n: usize,
    /// Per terminal, the length in database units of the Steiner tree of its place and the
    /// pins it stands for (`Term::pts`): the wire inside a child segment. 0 for a pin.
    pub inner: Vec<i64>,
}

fn manhattan(a: Point, b: Point) -> i64 {
    (i64::from(a.x) - i64::from(b.x)).abs() + (i64::from(a.y) - i64::from(b.y)).abs()
}

impl Shape {
    /// The tree of `entry` and `terms`.
    #[must_use]
    pub fn new(entry: Point, terms: &[Term], knobs: &BuildKnobs, lut: &Lut) -> Self {
        let n = terms.len();
        let mut pins = Vec::with_capacity(n + 1);
        pins.push((entry, 0_u32));
        for (i, t) in terms.iter().enumerate() {
            pins.push((t.at, u32::try_from(i + 1).unwrap_or(u32::MAX)));
        }
        let tree = steiner(&pins, &knobs.steiner, lut);
        let mut nodes = tree.nodes;
        // The pins come first, in input order; guard against a tree that lost one.
        while nodes.len() < n + 1 {
            nodes.push(pins[nodes.len()].0);
        }
        let total = nodes.len();
        let mut parent = vec![NONE; total];
        let mut children: Vec<Vec<u32>> = vec![Vec::new(); total];
        for &(p, c) in &tree.edges {
            if (p as usize) < total && (c as usize) < total && parent[c as usize] == NONE && c != 0
            {
                parent[c as usize] = p;
                children[p as usize].push(c);
            }
        }
        // A node the tree did not reach hangs off the root.
        for (v, par) in parent.iter_mut().enumerate().skip(1) {
            if *par == NONE {
                *par = 0;
                children[0].push(u32::try_from(v).unwrap_or(NONE));
            }
        }
        // Iterative post-order.
        let mut post = Vec::with_capacity(total);
        let mut stack = vec![(0_u32, 0_usize)];
        while let Some(&(v, i)) = stack.last() {
            if let Some(&c) = children[v as usize].get(i) {
                if let Some(top) = stack.last_mut() {
                    top.1 += 1;
                }
                stack.push((c, 0));
            } else {
                post.push(v);
                stack.pop();
            }
        }
        let inner = terms
            .iter()
            .map(|t| {
                t.pts.as_ref().map_or(0, |p| {
                    let mut pins = Vec::with_capacity(p.len() + 1);
                    pins.push((t.at, 0_u32));
                    for (i, s) in p.iter().enumerate() {
                        pins.push((s.at, u32::try_from(i + 1).unwrap_or(u32::MAX)));
                    }
                    steiner(&pins, &knobs.steiner, lut).length()
                })
            })
            .collect();
        Shape {
            nodes,
            parent,
            children,
            post,
            n,
            inner,
        }
    }

    /// Whether node `v` is a Steiner point (a buffer may sit on it).
    #[must_use]
    pub fn is_steiner(&self, v: u32) -> bool {
        v as usize > self.n
    }

    /// The candidate points inside the edge from `v` up to its parent, from the child end:
    /// the place and the distance from `v` along the path.
    #[must_use]
    pub fn interior(&self, node: u32, step: i64) -> Vec<(Point, i64)> {
        let up = self.parent[node as usize];
        if up == NONE {
            return Vec::new();
        }
        let (from, to) = (self.nodes[node as usize], self.nodes[up as usize]);
        let total = manhattan(from, to);
        // At most `MAX_PER_EDGE` points per edge: a finer step is raised.
        let step = step.max(1).max(total / MAX_PER_EDGE + 1);
        let mut out = Vec::new();
        let mut dist = step;
        while dist < total {
            out.push((along(from, to, dist), dist));
            dist += step;
        }
        out
    }
}

/// The point at distance `t` from `a` on the L path to `b`: horizontal first.
fn along(a: Point, b: Point, t: i64) -> Point {
    let dx = i64::from(b.x) - i64::from(a.x);
    let dy = i64::from(b.y) - i64::from(a.y);
    let hx = dx.abs();
    let clamp = |v: i64| i32::try_from(v).unwrap_or(0);
    if t <= hx {
        Point {
            x: clamp(i64::from(a.x) + dx.signum() * t),
            y: a.y,
        }
    } else {
        Point {
            x: b.x,
            y: clamp(i64::from(a.y) + dy.signum() * (t - hx)),
        }
    }
}

#[derive(Clone, Debug)]
struct Sol {
    /// Open capacitance in fF: pins and wire.
    c: f64,
    /// Required time in ps at this place.
    q: f64,
    cost: f64,
    /// Pin capacitance of the open sinks.
    pins: f64,
    fanout: f64,
    mt: f64,
    open: Vec<StageSink>,
    trace: u32,
}

/// Which numbers a solution is compared by besides the ones every stage check reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dominance {
    /// Required time: mode `full`, where the required time is the objective.
    CapRequired,
    /// Cost: the limits do not depend on the required time, so the least cost needs only the
    /// cost; equal ones keep the larger required time.
    CapCost,
}

/// The numbers of a solution that decide what it can still become.
#[derive(Clone, Copy, Debug)]
struct Key {
    c: f64,
    q: f64,
    cost: f64,
    pins: f64,
    fanout: f64,
    mt: f64,
}

impl Key {
    fn of(s: &Sol) -> Self {
        Key {
            c: s.c,
            q: s.q,
            cost: s.cost,
            pins: s.pins,
            fanout: s.fanout,
            mt: s.mt,
        }
    }

    /// Whether `self` is no worse than `k` in everything a later stage reads: the open
    /// capacitance, the pin capacitance, the fanout (no larger) and the smallest transition
    /// limit (no smaller), and in the numbers of the objective.
    fn no_worse(&self, k: &Key, dom: Dominance) -> bool {
        self.c <= k.c
            && self.pins <= k.pins
            && self.fanout <= k.fanout
            && self.mt >= k.mt
            && match dom {
                Dominance::CapRequired => self.q >= k.q,
                Dominance::CapCost => self.cost <= k.cost,
            }
    }
}

/// The indices of the solutions that no other solution dominates (the first of equal ones
/// stays).
fn keep(keys: &[Key], dom: Dominance) -> Vec<usize> {
    let mut order: Vec<usize> = (0..keys.len()).collect();
    order.sort_by(|&a, &b| {
        keys[a]
            .c
            .total_cmp(&keys[b].c)
            .then(keys[a].cost.total_cmp(&keys[b].cost))
            .then(keys[b].q.total_cmp(&keys[a].q))
            .then(a.cmp(&b))
    });
    let mut kept: Vec<usize> = Vec::new();
    for i in order {
        if !kept.iter().any(|&j| keys[j].no_worse(&keys[i], dom)) {
            kept.push(i);
        }
    }
    kept
}

/// The most distance in database units that the search of [`critical_len`] tries, so that every
/// coordinate stays inside the range of a point.
const CRITICAL_MAX: i64 = 1 << 28;

/// The critical length of the buffers: the longest wire, in database units, that the weakest of
/// them drives within its limits (`limit_share` times its capacitance and transition limits)
/// to the input pin of a buffer of its own kind, by the stage model. `None` when the wire has no
/// cost (a lumped model) or a buffer meets its limits at the largest distance tried (2^28 database units); 0 for a buffer that
/// breaks a limit at distance 1.
///
/// The candidate positions of the dynamic program are placed by a fraction of this length, the
/// wire segmenting of Alpert and Devgan (DAC 1997, `alpert97` in `docs/references.toml`), whose length for the delay objective is
/// that of the delay-optimal spacing of the repeaters; the objective here is the area under
/// the limits, so the length is the one the limits set. Ours. Cost: for each buffer about
/// 2 log2 of the length stage estimates; the caller asks once per net.
///
/// # Errors
/// What the stage model reports.
pub fn critical_len(
    model: &dyn StageModel,
    buffers: &[BufferCell],
    share: f64,
) -> Result<Option<i64>, Diagnostic> {
    let mut weakest: Option<i64> = None;
    for b in buffers {
        let out = b.out_at(Point { x: 0, y: 0 });
        let fits =
            |len: i64| -> Result<bool, Diagnostic> {
                let at = Point {
                    x: i32::try_from(len).unwrap_or(i32::MAX),
                    y: 0,
                };
                let sink = [StageSink {
                    at: Point {
                        x: out.x.saturating_add(at.x),
                        y: out.y,
                    },
                    cap_ff: b.in_cap_ff,
                }];
                let est = model.estimate(b.cell, out, &sink, Vg::in_slew(b))?;
                Ok(est.load_ff <= share * b.out_max_cap
                    && est.worst_slew_ps <= share * b.out_max_trans)
            };
        if !fits(1)? {
            return Ok(Some(0));
        }
        // Doubling to the first distance that breaks a limit, then bisection.
        let (mut ok, mut bad) = (1_i64, 2_i64);
        while bad <= CRITICAL_MAX && fits(bad)? {
            ok = bad;
            bad *= 2;
        }
        if bad > CRITICAL_MAX {
            continue;
        }
        while bad - ok > 1 {
            let mid = ok + (bad - ok) / 2;
            if fits(mid)? {
                ok = mid;
            } else {
                bad = mid;
            }
        }
        weakest = Some(weakest.map_or(ok, |w| w.min(ok)));
    }
    Ok(weakest)
}

/// The dynamic program.
pub struct Vg<'a> {
    /// The stage model.
    pub model: &'a dyn StageModel,
    /// The buffers.
    pub buffers: &'a [BufferCell],
    /// The knobs.
    pub knobs: &'a BuildKnobs,
    /// `false` is a wrong prune (by required time where the cost is the objective), for the
    /// tests of the tests.
    pub prune_by_cost: bool,
}

struct Run {
    arena: Vec<Node>,
    work: u64,
    candidates: u64,
    rw: f64,
    cw: f64,
    /// The largest pin capacitance and fanout of any stage the net may have.
    cap_bound: f64,
    fo_bound: f64,
}

impl Vg<'_> {
    /// The comparison of the solutions: by required time in mode `full`, by cost otherwise.
    /// `prune_by_cost` false is the wrong prune, by required time in the cost mode.
    fn dominance(&self) -> Dominance {
        if self.knobs.full || !self.prune_by_cost {
            Dominance::CapRequired
        } else {
            Dominance::CapCost
        }
    }

    /// The input slew assumed for a buffer stage (as the cluster builder).
    #[must_use]
    pub fn in_slew(b: &BufferCell) -> f64 {
        if b.in_max_trans.is_finite() {
            b.in_max_trans
        } else if b.out_max_trans.is_finite() {
            b.out_max_trans
        } else {
            0.0
        }
    }

    /// The estimate of the stage of buffer `b` at `at` over the open part of `s`, `None` when
    /// it breaks a limit.
    fn buffer_stage(
        &self,
        b: &BufferCell,
        at: Point,
        s: &Sol,
        run: &mut Run,
    ) -> Result<Option<StageEst>, Diagnostic> {
        let k = self.knobs;
        if s.pins > k.share * b.out_max_cap
            || s.fanout > k.share * b.out_max_fanout.min(k.max_fanout)
        {
            return Ok(None);
        }
        run.work += 1;
        let est = self
            .model
            .estimate(b.cell, b.out_at(at), &s.open, Self::in_slew(b))?;
        Ok((est.load_ff <= k.share * b.out_max_cap
            && est.worst_slew_ps <= k.share * b.out_max_trans.min(s.mt))
        .then_some(est))
    }

    /// The solutions at `at` with a buffer of each size added to each solution of `sols`,
    /// pruned together with `sols`.
    fn with_buffers(
        &self,
        sols: Vec<Sol>,
        at: Point,
        run: &mut Run,
    ) -> Result<Vec<Sol>, Diagnostic> {
        let mut all = sols;
        let base = all.len();
        run.candidates += 1;
        for i in 0..base {
            for (bi, b) in self.buffers.iter().enumerate() {
                let Some(est) = self.buffer_stage(b, at, &all[i], run)? else {
                    continue;
                };
                let q = all[i].q - est.delay_ps;
                let child = all[i].trace;
                run.arena.push(Node::Buf {
                    at,
                    buf: u32::try_from(bi).unwrap_or(NONE),
                    child,
                    q,
                });
                let trace = u32::try_from(run.arena.len() - 1).unwrap_or(NONE);
                let cost = all[i].cost + b.area_um2;
                all.push(Sol {
                    c: b.in_cap_ff,
                    q,
                    cost,
                    pins: b.in_cap_ff,
                    fanout: b.in_fanout,
                    mt: b.in_max_trans,
                    open: vec![StageSink {
                        at: b.in_at(at),
                        cap_ff: b.in_cap_ff,
                    }],
                    trace,
                });
            }
        }
        let keys: Vec<Key> = all.iter().map(Key::of).collect();
        let kept = keep(&keys, self.dominance());
        let mut slots: Vec<Option<Sol>> = all.into_iter().map(Some).collect();
        Ok(kept.into_iter().filter_map(|i| slots[i].take()).collect())
    }

    /// Moves every solution `d` database units up a wire.
    fn wire(sols: &mut [Sol], d: i64, run: &Run) {
        if d <= 0 {
            return;
        }
        #[allow(
            clippy::cast_precision_loss,
            reason = "lengths in dbu are far below 2^53"
        )]
        let d = d as f64;
        for s in sols {
            s.q -= run.rw * d * (run.cw * d * 0.5 + s.c);
            s.c += run.cw * d;
        }
    }

    /// The solutions of the join of `a` and `b`.
    fn join(&self, a: &[Sol], b: &[Sol], run: &mut Run) -> Vec<Sol> {
        let mut keys = Vec::with_capacity(a.len() * b.len());
        let mut pairs = Vec::with_capacity(a.len() * b.len());
        for (i, x) in a.iter().enumerate() {
            for (j, y) in b.iter().enumerate() {
                run.work += 1;
                let pins = x.pins + y.pins;
                let fanout = x.fanout + y.fanout;
                if pins > run.cap_bound || fanout > run.fo_bound {
                    continue;
                }
                keys.push(Key {
                    c: x.c + y.c,
                    q: x.q.min(y.q),
                    cost: x.cost + y.cost,
                    pins,
                    fanout,
                    mt: x.mt.min(y.mt),
                });
                pairs.push((i, j));
            }
        }
        let kept = keep(&keys, self.dominance());
        kept.into_iter()
            .map(|k| {
                let (x, y) = (&a[pairs[k].0], &b[pairs[k].1]);
                run.arena.push(Node::Join(x.trace, y.trace));
                let mut open = x.open.clone();
                open.extend_from_slice(&y.open);
                Sol {
                    c: keys[k].c,
                    q: keys[k].q,
                    cost: keys[k].cost,
                    pins: x.pins + y.pins,
                    fanout: x.fanout + y.fanout,
                    mt: x.mt.min(y.mt),
                    open,
                    trace: u32::try_from(run.arena.len() - 1).unwrap_or(NONE),
                }
            })
            .collect()
    }

    /// Whether the stage at the entry over `s` meets the limits; the required time at the
    /// driver input when it does.
    fn root_stage(
        &self,
        source: Source,
        entry: Point,
        s: &Sol,
        extra: &Extra,
    ) -> Result<Option<f64>, Diagnostic> {
        let k = self.knobs;
        let mut open = s.open.clone();
        open.extend_from_slice(&extra.sinks);
        let (fanout, mt) = (s.fanout + extra.fanout, s.mt.min(extra.mt));
        match source {
            Source::Driver(d) => {
                let est = self
                    .model
                    .estimate_driver(d.cell, d.out_pin, d.pin, entry, &open)?;
                let ok = est.load_ff <= k.share * d.max_cap
                    && fanout <= k.share * d.max_fanout.min(k.max_fanout)
                    && est.worst_slew_ps <= k.share * d.max_trans.min(mt);
                Ok(ok.then_some(s.q - est.delay_ps))
            }
            Source::Stage => {
                // The cluster builder's stage: the largest buffer, its load within the
                // capacitance limit and the gain target.
                let Some(b) = crate::choose::largest_of(self.buffers) else {
                    return Ok(None);
                };
                let est = self
                    .model
                    .estimate(b.cell, b.out_at(entry), &open, Self::in_slew(b))?;
                let ok = est.load_ff <= (k.share * b.out_max_cap).min(b.in_cap_ff * k.gain)
                    && fanout <= k.share * b.out_max_fanout.min(k.max_fanout)
                    && est.worst_slew_ps <= k.share * b.out_max_trans.min(mt);
                Ok(ok.then_some(s.q - est.delay_ps))
            }
        }
    }

    /// The best solution at the entry that meets the limits of the source: its index and the
    /// required time at the driver input.
    fn best_root(
        &self,
        source: Source,
        entry: Point,
        root: &[Sol],
        extra: &Extra,
    ) -> Result<Option<(usize, f64)>, Diagnostic> {
        let mut best: Option<(usize, f64)> = None;
        for (i, s) in root.iter().enumerate() {
            let Some(q) = self.root_stage(source, entry, s, extra)? else {
                continue;
            };
            let better = match best {
                None => true,
                Some((j, bq)) => {
                    let ord = if self.knobs.full {
                        q.total_cmp(&bq).then(root[j].cost.total_cmp(&s.cost))
                    } else {
                        root[j].cost.total_cmp(&s.cost).then(q.total_cmp(&bq))
                    };
                    ord.is_gt()
                }
            };
            if better {
                best = Some((i, q));
            }
        }
        Ok(best)
    }

    /// Solves the net of `terms` entered at `entry` (node 0 of `shape`).
    ///
    /// # Errors
    /// What the stage model reports.
    pub fn solve(
        &self,
        source: Source,
        shape: &Shape,
        terms: &[Term],
        extra: &Extra,
    ) -> Result<Out, Diagnostic> {
        let (rw, cw) = self.model.wire_rc();
        let k = self.knobs;
        let mut cap_bound = self
            .buffers
            .iter()
            .map(|b| k.share * b.out_max_cap)
            .fold(0.0, f64::max);
        let mut fo_bound = self
            .buffers
            .iter()
            .map(|b| k.share * b.out_max_fanout.min(k.max_fanout))
            .fold(0.0, f64::max);
        if let Source::Driver(d) = source {
            cap_bound = cap_bound.max(k.share * d.max_cap);
            fo_bound = fo_bound.max(k.share * d.max_fanout.min(k.max_fanout));
        }
        let mut run = Run {
            arena: Vec::new(),
            work: 0,
            candidates: 0,
            rw,
            cw,
            cap_bound,
            fo_bound,
        };
        let mut sets: Vec<Option<Vec<Sol>>> = vec![None; shape.nodes.len()];
        for &v in &shape.post {
            let vi = v as usize;
            // The terminal's own solution.
            let mut acc: Option<Vec<Sol>> = None;
            if vi >= 1 && vi <= shape.n {
                let t = &terms[vi - 1];
                run.arena
                    .push(Node::Leaf(u32::try_from(vi - 1).unwrap_or(NONE)));
                acc = Some(vec![Sol {
                    c: t.cap_ff,
                    q: if k.full { t.q_ps } else { 0.0 },
                    cost: 0.0,
                    pins: t.cap_ff,
                    fanout: t.fanout,
                    mt: t.max_trans,
                    open: {
                        let mut o = Vec::with_capacity(t.pts.as_ref().map_or(1, |p| p.len()));
                        t.sinks_into(&mut o);
                        o
                    },
                    trace: u32::try_from(run.arena.len() - 1).unwrap_or(NONE),
                }]);
                // The wire inside a child segment, from the place of the terminal to its pins.
                if let Some(a) = acc.as_mut() {
                    Self::wire(a, shape.inner[vi - 1], &run);
                }
            }
            for &c in &shape.children[vi] {
                let mut s = sets[c as usize].take().unwrap_or_default();
                // Up the edge from the child, buffering at the interior points.
                let total = manhattan(shape.nodes[c as usize], shape.nodes[vi]);
                let mut at = 0_i64;
                for (pt, t) in shape.interior(c, k.step_dbu) {
                    Self::wire(&mut s, t - at, &run);
                    at = t;
                    s = self.with_buffers(s, pt, &mut run)?;
                }
                Self::wire(&mut s, total - at, &run);
                acc = Some(match acc {
                    None => s,
                    Some(a) => self.join(&a, &s, &mut run),
                });
            }
            // A buffer may sit on a Steiner point and at the entry (behind the driver).
            if (vi == 0 || shape.is_steiner(v))
                && let Some(a) = acc.take()
            {
                acc = Some(self.with_buffers(a, shape.nodes[vi], &mut run)?);
            }
            sets[vi] = acc;
        }
        let root = sets[0].take().unwrap_or_default();
        let sol = self
            .best_root(source, shape.nodes[0], &root, extra)?
            .map(|(i, q)| Solution {
                root: root[i].trace,
                cost: root[i].cost,
                q,
                arena: std::mem::take(&mut run.arena),
            });
        let (work, candidates) = (run.work, run.candidates);
        Ok(Out {
            sol,
            work,
            candidates,
        })
    }
}
