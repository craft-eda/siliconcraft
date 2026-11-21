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
//! Recover mode ([`Vg::solve_recover`], after \[@lillis96\] and the minimum-cost buffering of
//! \[@shi04\]): the least cost among the solutions whose required time at the driver input is at
//! least a floor. The cost is an integer, the width of the buffers in placement sites (`BufferCell::width_sites`), so the
//! comparison is exact. A solution carries three numbers that decide what it can become:
//! open capacitance, required time and cost. It is dropped when another is no worse in all of
//! open capacitance, pin capacitance, fanout, transition limit, required time and cost. The
//! quadratic comparison of the other modes is replaced by sort and sweep: the solutions are
//! grouped by (fanout, transition limit), sorted by (cost, capacitance, required time down,
//! index), and swept with a staircase over the capacitance that holds the largest required time
//! seen at or below each capacitance. A solution is dropped when the staircase holds a required
//! time at least as large at a capacitance no larger, with no larger pin capacitance; when the
//! entry has larger pin capacitance the solution stays, so the sweep never drops a solution
//! that is not dominated, and keeps some that are.
//!
//! Optionally the preslack prune of \[@alpert07; @shi03\] drops a solution whose required time
//! minus `r_min` times its open capacitance is below the floor, where `r_min` is a lower bound of
//! the slope of any stage delay over its load ([`StageModel::min_load_slope`]); a model with a
//! wire gives none and the prune is off.
//!
//! Bound of the recover mode. The cost of a solution is at most `C_max` = (candidates of the net)
//! times (the largest buffer width in sites), so there are at most `C_max + 1` cost values; with
//! `Recover::max_sites` (the width of a tree known to meet the floor: the tree of the timing
//! pass, and the old tree when it meets the floor too) a partial solution above that width is
//! dropped, since the cost only grows going up the tree, and it is dropped before its stage is
//! estimated: a buffer that would take a solution over the bound is not tried. With
//! `Recover::drv_min_ps` (the delay of the driver stage over the least load any solution leaves
//! on it) a partial solution is also dropped when its required time less that delay is below the
//! floor: the stage delay grows with its load and every wire and buffer above only adds delay, so
//! the required time at the driver input cannot reach the floor; a buffer is not tried on a
//! solution that its own least delay (over no load) takes under that floor. The cuts are exact:
//! they drop only solutions that cannot be the answer. After the sweep a node
//! keeps, per class and cost value, one solution for each step of the capacitance staircase, a
//! step being a distinct open capacitance: at most `C_max + 1` times the distinct capacitances
//! per class, plus the solutions kept only because the staircase entry had a larger pin
//! capacitance, which have no bound here. Two cuts make the sets small. The first is exact:
//! when the sums of the pin capacitance and of the fanout over every terminal of the net cannot
//! reach the largest limit of any stage, neither decides anything and neither is compared. The
//! second is a resolution (`Recover::q_res_ps`, `c_res_ff`; a tolerance prune of the kind of the
//! approximations of \[@li05\], with values of our own): a solution within that much of a
//! kept one of no larger cost and capacitance is dropped; the final tree is judged again by the
//! exact model of a tree, so the resolution costs at most a part of the relaxation. So there is
//! no closed bound; the work is measured, and a run past `Recover::work_cap` gives up with no
//! solution (the work is a count, so the answer does not depend on the host).
//!
//! The work of a net is what [`Out::work`] counts: at a candidate the kept solutions times the
//! buffers (stage estimates); at a join, when the pins and the fanout are not compared and every
//! solution has one transition limit, the frontier merge (the solutions of both sets times the
//! frontier of (capacitance, width) of the other side, not their product), else the product of
//! the two child sets; the sweep adds O(n log n) per node with n the solutions before the prune.
//! Memory: the solutions of one node and the decision arena of the net, by the candidates and
//! solutions of the net only.

use sc_api::diag::Diagnostic;
use sc_core::geom::Point;
use sc_core::id::LibCellId;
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
    /// The width of the buffers in placement sites (recover mode; 0 in the other modes).
    pub sites: u64,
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
    /// The width of the buffers in sites (recover mode).
    sites: u64,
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
    /// Required time and cost (the cost in sites): recover mode.
    Recover,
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
    /// The key of `s`; in recover mode (`sites`) the cost is the width in sites.
    fn of(s: &Sol, sites: bool) -> Self {
        Key {
            c: s.c,
            q: s.q,
            cost: if sites { sites_f(s.sites) } else { s.cost },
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
                Dominance::Recover => self.q >= k.q && self.cost <= k.cost,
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

/// A staircase key: a capacitance ordered by `total_cmp`.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Cap(f64);
impl Eq for Cap {}
impl PartialOrd for Cap {
    fn partial_cmp(&self, o: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(o))
    }
}
impl Ord for Cap {
    fn cmp(&self, o: &Self) -> std::cmp::Ordering {
        self.0.total_cmp(&o.0)
    }
}

/// The indices, in ascending order, of the solutions that the sweep of recover mode keeps: sort
/// and sweep in place of the quadratic [`keep`]. Within a class (equal fanout and transition
/// limit) the solutions are sorted by (cost, capacitance, required time down, index) and a
/// staircase over the capacitance holds, for the capacitances of the entries kept so far, the
/// largest required time and the pin capacitance of that entry. A solution is dropped when the
/// last entry at or below its capacitance has a required time no smaller and a pin capacitance
/// no larger; it never drops a solution that [`keep`] with [`Dominance::Recover`] keeps, except
/// in favour of one that dominates it. Cost: O(n log n) for n solutions.
fn sweep(keys: &[Key], q_res: f64, c_res: f64) -> Vec<usize> {
    let mut order: Vec<usize> = (0..keys.len()).collect();
    order.sort_by(|&a, &b| {
        let (x, y) = (&keys[a], &keys[b]);
        x.fanout
            .total_cmp(&y.fanout)
            .then(y.mt.total_cmp(&x.mt))
            .then(x.cost.total_cmp(&y.cost))
            .then(x.c.total_cmp(&y.c))
            .then(y.q.total_cmp(&x.q))
            .then(a.cmp(&b))
    });
    let mut kept: Vec<usize> = Vec::new();
    // The staircase: capacitance to (required time, pin capacitance); the required time grows
    // with the capacitance.
    let mut stairs: std::collections::BTreeMap<Cap, (f64, f64)> = std::collections::BTreeMap::new();
    let mut class: Option<(f64, f64)> = None;
    for i in order {
        let k = &keys[i];
        if class.is_none_or(|(f, m)| f.total_cmp(&k.fanout).is_ne() || m.total_cmp(&k.mt).is_ne()) {
            class = Some((k.fanout, k.mt));
            stairs.clear();
        }
        let hit = stairs
            .range(..=Cap(k.c + c_res))
            .next_back()
            .map(|(_, v)| *v);
        if let Some((q, pins)) = hit
            && q + q_res >= k.q
            && pins <= k.pins
        {
            continue;
        }
        kept.push(i);
        if hit.is_none_or(|(q, _)| q < k.q) {
            // Entries above this capacitance that it beats in required time are dropped from
            // the staircase (their pin capacitance may be smaller: a later solution they would
            // have dropped is kept, which is safe).
            let above: Vec<Cap> = stairs
                .range(Cap(k.c)..)
                .take_while(|(_, v)| v.0 <= k.q)
                .map(|(c, _)| *c)
                .collect();
            for c in above {
                stairs.remove(&c);
            }
            stairs.insert(Cap(k.c), (k.q, k.pins));
        }
    }
    kept.sort_unstable();
    kept
}

/// The most distance in database units that the search of [`critical_len`] tries, so that every
/// coordinate stays inside the range of a point.
const CRITICAL_MAX: i32 = 1 << 28;

/// The critical length of the buffers: the longest wire, in database units, that the weakest of
/// them drives within its limits (`limit_share` times its capacitance and transition limits)
/// to the input pin of a buffer of its own kind, by the stage model. `None` when no buffer
/// breaks a limit within 2^28 units (a model with no wire cost, or limits that the wire does not
/// reach); `Some(0)` when a buffer breaks a limit at distance 1.
///
/// The candidate positions of the dynamic program are placed by a fraction of this length.
/// Wires are segmented before buffer insertion (`alpert97` in `docs/references.toml`); the
/// length rule is the limit-driven one stated here, not that source's. Cost: for each buffer
/// about 2 log2 of the length stage estimates; the caller asks once per net.
///
/// # Errors
/// What the stage model reports.
pub fn critical_len(
    model: &dyn StageModel,
    buffers: &[BufferCell],
    share: f64,
) -> Result<Option<i64>, Diagnostic> {
    let (rw, cw) = model.wire_rc();
    if rw == 0.0 && cw == 0.0 {
        return Ok(None);
    }
    let mut weakest: Option<i64> = None;
    for b in buffers {
        let out = b.out_at(Point { x: 0, y: 0 });
        let fits =
            |len: i32| -> Result<bool, Diagnostic> {
                let sink = [StageSink {
                    at: Point {
                        x: out.x.saturating_add(len),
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
        let (mut ok, mut bad) = (1_i32, 2_i32);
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
        weakest = Some(weakest.map_or(i64::from(ok), |w| w.min(i64::from(ok))));
    }
    Ok(weakest)
}

#[allow(clippy::cast_precision_loss, reason = "site counts are far below 2^53")]
fn sites_f(n: u64) -> f64 {
    n as f64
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
    /// The input slew in ps at which the stage of a buffer is timed. `None`: the transition
    /// limit of its input pin ([`Vg::in_slew`]), the assumption of the cluster builder. A caller
    /// that wants the delay of a buffer at the slew a real stage gives it (the timing pass of
    /// `opt.rebuffer`: the target slew of the buffer list) sets it.
    pub in_slew_ps: Option<f64>,
}

/// The recover mode: the least cost, in placement sites, among the solutions whose required
/// time at the driver input is at least `floor`.
#[derive(Clone, Copy, Debug)]
pub struct Recover {
    /// The floor on the required time at the driver input in ps, in the frame of the terminals.
    pub floor: f64,
    /// The lower bound of the slope of a stage delay over its load for the preslack prune
    /// ([`Recover::r_min_of`]); `None` switches the prune off.
    pub r_min: Option<f64>,
    /// The quadratic comparison in place of the sweep, the reference of the tests.
    pub quadratic: bool,
    /// The most work units of the run: past it the run gives up and returns no solution (the
    /// work is a count, so the answer does not depend on the speed of the host). `None` is no
    /// cap.
    pub work_cap: Option<u64>,
    /// The resolution of the required time in ps: a solution whose required time is at most
    /// this much above that of a kept one of no larger cost and capacitance is dropped. 0 is
    /// the exact comparison.
    pub q_res_ps: f64,
    /// The resolution of the open capacitance in fF, as `q_res_ps`.
    pub c_res_ff: f64,
    /// A width in sites that a solution is known to reach at the floor (the width of a tree
    /// that meets it): the cost only grows going up the tree, so a partial solution above it
    /// cannot lead to a better answer and is dropped. `None` is no bound.
    pub max_sites: Option<u64>,
    /// The product of the two sets at a join in place of the frontier merge, the reference of the
    /// tests (the answer is the same, the work larger).
    pub product_join: bool,
    /// A lower bound in ps of the delay of the driver stage over any load a solution can leave
    /// on it ([`Recover::drv_min_of`]): the required time at the driver input is the required
    /// time at the entry less that delay, and a stage delay grows with its load, so a partial
    /// solution whose required time less this bound is below `floor` cannot reach it. 0 is no
    /// bound beyond the floor itself.
    pub drv_min_ps: f64,
}

impl Recover {
    /// The `drv_min_ps` of a driver: the delay of its stage over `pin_ff`, the least capacitance
    /// any solution leaves on it (the smallest pin of the leaves and of the buffers; the wire
    /// only adds), with the load at the entry. A delay that is not a number gives 0.
    ///
    /// # Errors
    /// What the stage model reports.
    pub fn drv_min_of(
        model: &dyn StageModel,
        driver: &DriverIn,
        entry: Point,
        pin_ff: f64,
    ) -> Result<f64, Diagnostic> {
        let pin_ff = if pin_ff.is_finite() {
            pin_ff.max(0.0)
        } else {
            0.0
        };
        let est = model.estimate_driver(
            driver.cell,
            driver.out_pin,
            driver.pin,
            entry,
            &[StageSink {
                at: entry,
                cap_ff: pin_ff,
            }],
        )?;
        Ok(if est.delay_ps.is_finite() {
            est.delay_ps.max(0.0)
        } else {
            0.0
        })
    }

    /// The `r_min` of the buffers and the driver cell: the smallest
    /// [`StageModel::min_load_slope`] of them. `None` when the model has a wire, or a cell has
    /// no slope or a negative one.
    #[must_use]
    pub fn r_min_of(
        model: &dyn StageModel,
        driver: LibCellId,
        buffers: &[BufferCell],
    ) -> Option<f64> {
        // A model with a wire has stage delays that are no plain lookup of the pin load.
        if model.wire_rc() != (0.0, 0.0) {
            return None;
        }
        let mut r = f64::INFINITY;
        for c in std::iter::once(driver).chain(buffers.iter().map(|b| b.cell)) {
            let s = model.min_load_slope(c)?;
            if s.is_nan() || s < 0.0 {
                return None;
            }
            r = r.min(s);
        }
        r.is_finite().then_some(r)
    }
}

struct Run {
    rec: Option<Recover>,
    arena: Vec<Node>,
    work: u64,
    candidates: u64,
    rw: f64,
    cw: f64,
    /// The largest pin capacitance and fanout of any stage the net may have.
    cap_bound: f64,
    fo_bound: f64,
    /// Whether the pin capacitance and the fanout of a solution can reach a limit at all: the
    /// sums over every terminal of the net against the largest limit of any stage. When they
    /// cannot, no stage of this net ever breaks the limit on them, so they decide nothing and
    /// are left out of the dominance comparison (an exact reduction, not a heuristic).
    track_pins: bool,
    track_fo: bool,
    /// Recover mode: per buffer, the least delay its stage can have (over no load), made when
    /// first asked for ([`Vg::buffer_delay_min`]).
    buf_min: Vec<Option<f64>>,
}

/// Whether a recover run is past its work cap.
fn over_cap(run: &Run) -> bool {
    run.rec
        .and_then(|r| r.work_cap)
        .is_some_and(|cap| run.work > cap)
}

/// The result of a run that gave up at its work cap.
fn given_up(run: &Run) -> Out {
    Out {
        sol: None,
        work: run.work,
        candidates: run.candidates,
    }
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

    /// The input slew of the stage of buffer `b`: [`Vg::in_slew_ps`] or the limit of its pin.
    fn slew_of(&self, b: &BufferCell) -> f64 {
        self.in_slew_ps.unwrap_or_else(|| Self::in_slew(b))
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
            .estimate(b.cell, b.out_at(at), &s.open, self.slew_of(b))?;
        Ok((est.load_ff <= k.share * b.out_max_cap
            && est.worst_slew_ps <= k.share * b.out_max_trans.min(s.mt))
        .then_some(est))
    }

    /// The least delay of the stage of buffer `bi` over any load, in ps: its delay over a pin of
    /// no capacitance at its own output (the stage delay grows with its load). 0 when the model
    /// gives no number.
    fn buffer_delay_min(&self, bi: usize, at: Point, run: &mut Run) -> Result<f64, Diagnostic> {
        if let Some(d) = run.buf_min[bi] {
            return Ok(d);
        }
        let b = &self.buffers[bi];
        let out = b.out_at(at);
        let est = self.model.estimate(
            b.cell,
            out,
            &[StageSink {
                at: out,
                cap_ff: 0.0,
            }],
            self.slew_of(b),
        )?;
        let d = if est.delay_ps.is_finite() {
            est.delay_ps.max(0.0)
        } else {
            0.0
        };
        run.buf_min[bi] = Some(d);
        Ok(d)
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
        let max_sites = run.rec.and_then(|r| r.max_sites);
        for i in 0..base {
            for (bi, b) in self.buffers.iter().enumerate() {
                // A solution above the width bound is dropped by the prune whatever its other
                // numbers are, so it is not made and its stage is not estimated.
                if max_sites.is_some_and(|m| all[i].sites + u64::from(b.width_sites) > m) {
                    continue;
                }
                // The same for a solution that the delay of the buffer and of the driver take
                // under the floor whatever the load: the delays only grow with it.
                if let Some(r) = run.rec
                    && all[i].q - self.buffer_delay_min(bi, at, run)? - r.drv_min_ps < r.floor
                {
                    continue;
                }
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
                let sites = all[i].sites + run.rec.map_or(0, |_| u64::from(b.width_sites));
                all.push(Sol {
                    c: b.in_cap_ff,
                    q,
                    cost,
                    sites,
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
        let keys: Vec<Key> = all.iter().map(|s| Key::of(s, run.rec.is_some())).collect();
        let kept = self.prune(&keys, run);
        let mut slots: Vec<Option<Sol>> = all.into_iter().map(Some).collect();
        Ok(kept.into_iter().filter_map(|i| slots[i].take()).collect())
    }

    /// The indices of the solutions to keep: the quadratic comparison of the mode, or in recover
    /// mode the preslack prune, then the sweep (the quadratic comparison when asked for, and by
    /// required time alone for the wrong prune of the tests).
    fn prune(&self, keys: &[Key], run: &Run) -> Vec<usize> {
        let slim: Vec<Key>;
        let keys = if run.track_pins && run.track_fo {
            keys
        } else {
            slim = keys
                .iter()
                .map(|k| Key {
                    pins: if run.track_pins { k.pins } else { 0.0 },
                    fanout: if run.track_fo { k.fanout } else { 0.0 },
                    ..*k
                })
                .collect();
            &slim
        };
        let Some(rec) = run.rec else {
            return keep(keys, self.dominance());
        };
        let alive: Vec<usize> = (0..keys.len())
            .filter(|&i| {
                // Stage delays and wire delays are not negative, so the required time at the
                // driver input is at most the required time here: below the floor is dead.
                keys[i].q - rec.drv_min_ps >= rec.floor
                    && rec.max_sites.is_none_or(|m| keys[i].cost <= sites_f(m))
                    && rec
                        .r_min
                        .is_none_or(|r| keys[i].q - r * keys[i].c >= rec.floor)
            })
            .collect();
        let sub: Vec<Key> = alive.iter().map(|&i| keys[i]).collect();
        let kept = if !self.prune_by_cost {
            keep(&sub, Dominance::CapRequired)
        } else if rec.quadratic {
            keep(&sub, Dominance::Recover)
        } else {
            sweep(&sub, rec.q_res_ps, rec.c_res_ff)
        };
        kept.into_iter().map(|j| alive[j]).collect()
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

    /// Whether the join of recover mode can use the frontier merge ([`Vg::frontier_pairs`]):
    /// the pin capacitance and the fanout cannot reach a limit on this net and every solution
    /// of both sides has the same transition limit, so a pair is compared by open capacitance,
    /// required time and cost alone.
    fn frontier_join_ok(&self, a: &[Sol], b: &[Sol], run: &Run) -> bool {
        if run.rec.is_none_or(|r| r.product_join)
            || run.track_pins
            || run.track_fo
            || !self.prune_by_cost
        {
            return false;
        }
        let Some(m) = a.first().map(|s| s.mt) else {
            return false;
        };
        a.iter().chain(b).all(|s| s.mt.total_cmp(&m).is_eq())
    }

    /// The candidates of a join in recover mode, without the product of the two sets. The
    /// required time of a pair is the smaller of the two, so with the solutions of both sides
    /// taken in order of falling required time, a solution `x` is paired only with the
    /// solutions of the other side already seen (a required time no smaller than its own),
    /// and of those only with the ones no other of them beats in both open capacitance and
    /// cost: any other pair is dominated by the pair with such a one (same required time,
    /// no larger capacitance and cost). The frontier of (capacitance, cost) is kept sorted, so
    /// the work is the solutions of both sets times the frontier, not their product.
    fn frontier_pairs(a: &[Sol], b: &[Sol], run: &mut Run) -> (Vec<Key>, Vec<(usize, usize)>) {
        // (required time, side, index) by falling required time, ties by side and index.
        let mut order: Vec<(f64, bool, usize)> = a
            .iter()
            .enumerate()
            .map(|(i, s)| (s.q, false, i))
            .chain(b.iter().enumerate().map(|(i, s)| (s.q, true, i)))
            .collect();
        order.sort_by(|x, y| y.0.total_cmp(&x.0).then(x.1.cmp(&y.1)).then(x.2.cmp(&y.2)));
        // Per side the frontier: indices by rising capacitance, falling width.
        let mut fr: [Vec<usize>; 2] = [Vec::new(), Vec::new()];
        let mut keys = Vec::new();
        let mut pairs = Vec::new();
        for (_, side, i) in order {
            if over_cap(run) {
                break;
            }
            let (own, other) = if side { (b, a) } else { (a, b) };
            let x = &own[i];
            for &j in &fr[usize::from(!side)] {
                run.work += 1;
                let y = &other[j];
                keys.push(Key {
                    c: x.c + y.c,
                    q: x.q,
                    cost: sites_f(x.sites + y.sites),
                    pins: x.pins + y.pins,
                    fanout: x.fanout + y.fanout,
                    mt: x.mt,
                });
                pairs.push(if side { (j, i) } else { (i, j) });
            }
            let f = &mut fr[usize::from(side)];
            let beaten = f
                .iter()
                .any(|&k| own[k].c <= x.c && own[k].sites <= x.sites);
            if !beaten {
                f.retain(|&k| !(x.c <= own[k].c && x.sites <= own[k].sites));
                let at = f.partition_point(|&k| own[k].c < x.c);
                f.insert(at, i);
            }
        }
        (keys, pairs)
    }

    /// The solutions of the join of `a` and `b`.
    fn join(&self, a: &[Sol], b: &[Sol], run: &mut Run) -> Vec<Sol> {
        let (keys, pairs) = if self.frontier_join_ok(a, b, run) {
            Self::frontier_pairs(a, b, run)
        } else {
            let mut keys = Vec::with_capacity(a.len() * b.len());
            let mut pairs = Vec::with_capacity(a.len() * b.len());
            for (i, x) in a.iter().enumerate() {
                if over_cap(run) {
                    break;
                }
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
                        cost: if run.rec.is_some() {
                            sites_f(x.sites + y.sites)
                        } else {
                            x.cost + y.cost
                        },
                        pins,
                        fanout,
                        mt: x.mt.min(y.mt),
                    });
                    pairs.push((i, j));
                }
            }
            (keys, pairs)
        };
        let kept = self.prune(&keys, run);
        kept.into_iter()
            .map(|k| {
                let (x, y) = (&a[pairs[k].0], &b[pairs[k].1]);
                run.arena.push(Node::Join(x.trace, y.trace));
                let mut open = x.open.clone();
                open.extend_from_slice(&y.open);
                Sol {
                    c: keys[k].c,
                    q: keys[k].q,
                    cost: x.cost + y.cost,
                    sites: x.sites + y.sites,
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
                    .estimate(b.cell, b.out_at(entry), &open, self.slew_of(b))?;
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
        rec: Option<&Recover>,
    ) -> Result<Option<(usize, f64)>, Diagnostic> {
        let mut best: Option<(usize, f64)> = None;
        for (i, s) in root.iter().enumerate() {
            let Some(q) = self.root_stage(source, entry, s, extra)? else {
                continue;
            };
            if rec.is_some_and(|r| q < r.floor) {
                continue;
            }
            let better = match best {
                None => true,
                // Recover mode: the least cost in sites, then the larger required time, then
                // the lower arena index.
                Some((j, bq)) if rec.is_some() => root[j]
                    .sites
                    .cmp(&s.sites)
                    .then(q.total_cmp(&bq))
                    .then(s.trace.cmp(&root[j].trace).reverse())
                    .is_gt(),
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
        self.run(source, shape, terms, extra, None)
    }

    /// Solves the net in recover mode: the least cost in sites among the solutions with a
    /// required time at the driver input of at least `rec.floor`, ties to the larger required
    /// time, then the lower arena index. The terminals' `q_ps` count whatever `knobs.full` is.
    /// `Out::sol` is `None` when no solution reaches the floor within the limits.
    ///
    /// # Errors
    /// What the stage model reports.
    pub fn solve_recover(
        &self,
        source: Source,
        shape: &Shape,
        terms: &[Term],
        extra: &Extra,
        rec: &Recover,
    ) -> Result<Out, Diagnostic> {
        self.run(source, shape, terms, extra, Some(*rec))
    }

    #[allow(clippy::too_many_lines, reason = "the steps of one run in order")]
    fn run(
        &self,
        source: Source,
        shape: &Shape,
        terms: &[Term],
        extra: &Extra,
        rec: Option<Recover>,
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
            rec,
            arena: Vec::new(),
            work: 0,
            candidates: 0,
            rw,
            cw,
            cap_bound,
            fo_bound,
            track_pins: terms.iter().map(|t| t.cap_ff).sum::<f64>()
                + extra.sinks.iter().map(|x| x.cap_ff).sum::<f64>()
                > cap_bound,
            track_fo: terms.iter().map(|t| t.fanout).sum::<f64>() + extra.fanout > fo_bound,
            buf_min: vec![None; self.buffers.len()],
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
                    q: if k.full || rec.is_some() { t.q_ps } else { 0.0 },
                    cost: 0.0,
                    sites: 0,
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
                    if over_cap(&run) {
                        return Ok(given_up(&run));
                    }
                }
                Self::wire(&mut s, total - at, &run);
                acc = Some(match acc {
                    None => s,
                    Some(a) => self.join(&a, &s, &mut run),
                });
                if over_cap(&run) {
                    return Ok(given_up(&run));
                }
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
            .best_root(source, shape.nodes[0], &root, extra, rec.as_ref())?
            .map(|(i, q)| Solution {
                root: root[i].trace,
                cost: root[i].cost,
                sites: root[i].sites,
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
