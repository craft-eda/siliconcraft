//! Greedy deferred-merge embedding: the bottom-up phase.
//!
//! The subtrees of one level are nodes of an arena (the arrays of one tree, sized by its own
//! sinks). Each node has a merging region ([`Trr`]), the delays and load at its top
//! ([`Side`]), the wire lengths to its two children and, where a buffer drives it, the cell.
//! The topology comes from greedy merging \[@edahiro93\]: the pair with the least merge cost
//! (the wire of the merge, detour included) is merged next. Merges run in rounds: in each round
//! every active node finds its partner of least cost (ties by node ID), all mutually nearest
//! pairs are merged in parallel, and the new nodes are appended in pair order. A round with no
//! mutual pair merges the pair of least (cost, ID, ID). The result is the same at any thread
//! count.
//!
//! The partner search uses an R-tree (`rstar`) over the regions in `(u, v)`: a box query of
//! half side `R` finds every region within rectilinear distance `R`, `R` grows by 4 until a
//! region is found, and a second query with `R` set to the best cost so far finds every
//! region that could cost less (a merge never costs less than the distance). The index is
//! built per round from the active nodes (`bulk_load`, serial, `O(m log m)` in the active
//! nodes of the round, small against the partner queries and merges, which run in parallel).
//! A round of at most [`BRUTE`] nodes compares all pairs instead.
//!
//! With buffering on, a merge whose stage (the merged load and wire seen by the strongest
//! cell) would break a limit first puts a buffer on each side that has none, so both sides of
//! the merge sit on the same buffer level, as in level-balanced buffered zero-skew trees
//! \[@chen96\]; a merge that still breaks a limit is counted.

use rstar::primitives::{GeomWithData, Rectangle};
use rstar::{AABB, RTree};
use sc_api::diag::Diagnostic;
use sc_kernel::Job;

use crate::build::Stage;
use crate::codes::INTERNAL;
use crate::geom::Trr;
use crate::merge::{Side, split, through};
use crate::model::{BuildLimits, DelayModel, pick_cell, stage_fits};

/// No node, no sink.
pub const NONE: u32 = u32::MAX;
/// No cell: no buffer at the node.
pub const NO_CELL: u16 = u16::MAX;
/// The most active nodes of a round that compare all pairs instead of using the index.
pub const BRUTE: usize = 64;

/// One subtree. 104 bytes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Node {
    /// The merging region.
    pub arc: Trr,
    /// The delays and load at the node's point, below its buffer if it has one.
    pub below: Side,
    /// The largest Elmore delay of the wire from the point to the leaves of its stage (the
    /// next buffers or sinks), below its buffer.
    pub w: f64,
    /// The children, [`NONE`] for a leaf.
    pub kids: [u32; 2],
    /// The planned wire to each child in database units, detour included.
    pub e: [i64; 2],
    /// The sink of a leaf, else [`NONE`].
    pub sink: u32,
    /// The cell of the buffer at the point, else [`NO_CELL`].
    pub cell: u16,
    /// The input slew of the buffer in ps where the builder knows it (the output of a delay
    /// stage that drives it alone); NaN: the model's assumed slew.
    pub in_slew: f64,
    /// What the buffer is for.
    pub stage: Stage,
}

impl Node {
    /// A leaf for a sink at its point.
    #[must_use]
    pub fn leaf(sink: u32, arc: Trr, cap: f64, offset: f64) -> Node {
        Node {
            arc,
            below: Side {
                tmax: offset,
                tmin: offset,
                cap,
            },
            w: 0.0,
            kids: [NONE; 2],
            e: [0; 2],
            sink,
            cell: NO_CELL,
            in_slew: f64::NAN,
            stage: Stage::Cluster,
        }
    }

    /// The input slew of the buffer: the known one, else the model's assumed slew.
    #[must_use]
    pub fn slew_in(&self, m: &dyn DelayModel) -> f64 {
        if self.in_slew.is_nan() {
            m.assumed_slew()
        } else {
            self.in_slew
        }
    }

    /// The active-edge slew at the output of the buffer, the input slew of what it drives;
    /// the assumed slew for a node without a buffer.
    #[must_use]
    pub fn slew_out(&self, m: &dyn DelayModel) -> f64 {
        if self.cell == NO_CELL {
            return m.assumed_slew();
        }
        m.slew_at(usize::from(self.cell), self.below.cap, self.slew_in(m))
    }

    /// The delays, load and stage wire seen from above: through the buffer if it has one.
    #[must_use]
    pub fn above(&self, m: &dyn DelayModel) -> (Side, f64) {
        if self.cell == NO_CELL {
            return (self.below, self.w);
        }
        let i = usize::from(self.cell);
        let d = m.delay_at(i, self.below.cap, self.slew_in(m));
        (
            Side {
                tmax: self.below.tmax + d,
                tmin: self.below.tmin + d,
                cap: m.cells()[i].in_cap_ff,
            },
            0.0,
        )
    }
}

/// What a build reads.
pub struct Cx<'a> {
    /// The delay model.
    pub model: &'a dyn DelayModel,
    /// The limits.
    pub lim: &'a BuildLimits,
    /// The job, charged one unit per merge.
    pub job: &'a Job,
}

impl Cx<'_> {
    /// Whether the strongest cell drives a stage of `load` and wire `w` within the limits.
    #[must_use]
    pub fn strong_fits(&self, load: f64, w: f64) -> bool {
        let n = self.model.cells().len();
        n > 0 && stage_fits(self.model, self.lim, n - 1, load, w)
    }
}

/// The merge of two nodes, without buffers added: the new node (children unset) and its cost.
fn join(a: &Node, b: &Node, cx: &Cx<'_>) -> Result<(Node, i64), Diagnostic> {
    let wire = cx.model.wire();
    let (sa, wa) = a.above(cx.model);
    let (sb, wb) = b.above(cx.model);
    let l = a.arc.dist(&b.arc);
    let mut s = split(sa, sb, l, wire, cx.lim.skew_bound_ps);
    // A detour adds at most `max_detour_dbu`; the skew it leaves is reported by the evaluation.
    let most = l.saturating_add(cx.lim.max_detour_dbu);
    s.ea = s.ea.min(most);
    s.eb = s.eb.min(most);
    let arc = a.arc.grow(s.ea).meet(&b.arc.grow(s.eb)).ok_or_else(|| {
        Diagnostic::new(
            INTERNAL,
            format!(
                "the merging regions of two subtrees at distance {l} do not meet with wires {} and {}",
                s.ea, s.eb
            ),
        )
    })?;
    let (ta, tb) = (through(sa, s.ea, wire), through(sb, s.eb, wire));
    let w = (wa + wire.elmore(s.ea, sa.cap)).max(wb + wire.elmore(s.eb, sb.cap));
    Ok((
        Node {
            arc,
            below: Side {
                tmax: ta.tmax.max(tb.tmax),
                tmin: ta.tmin.min(tb.tmin),
                cap: ta.cap + tb.cap,
            },
            w,
            kids: [NONE; 2],
            e: [s.ea, s.eb],
            sink: NONE,
            cell: NO_CELL,
            in_slew: f64::NAN,
            stage: Stage::Cluster,
        },
        s.ea + s.eb,
    ))
}

/// The most delay buffers one merge puts on its faster side.
pub const MAX_CHAIN: usize = 32;

/// A merge decided in a round.
struct Merged {
    /// The cells of the two sides after the merge (a side may have gained a buffer).
    cells: [u16; 2],
    /// The delay buffers put on each side, bottom first; each drives the one before it (the
    /// first drives the side). Their first child is set at the commit.
    chains: [Vec<Node>; 2],
    node: Node,
    /// The stage of the merge breaks a limit even with buffers on both sides.
    over: bool,
}

/// A delay buffer of cell `cell` at the point of `n`, driving `n`.
fn wrap(n: &Node, cell: u16, m: &dyn DelayModel) -> Node {
    let (s, _) = n.above(m);
    Node {
        arc: n.arc,
        below: s,
        w: 0.0,
        kids: [NONE; 2],
        e: [0; 2],
        sink: NONE,
        cell,
        in_slew: f64::NAN,
        stage: Stage::Cluster,
    }
}

fn cell_id(c: usize) -> u16 {
    u16::try_from(c).unwrap_or(NO_CELL)
}

/// The merge of nodes `i` and `j`. With buffering on:
///
/// - Delay buffers: while the faster side is behind the slower one by at least the delay of
///   one more buffer stage on it (its own buffer if it has none, else the weakest cell driving
///   its buffer), that stage is added, up to [`MAX_CHAIN`]. The rest is balanced by the tapping
///   point and, where needed, a detour. This is our rule: a stage of buffer delay costs far
///   less wire than the detour that would give the same delay (a gate input whose offset is
///   the latency of the tree below it needs that much).
/// - Stage limits: when the merged stage breaks a limit for the strongest cell, each side
///   without a buffer gets the weakest cell that drives it within the limits.
fn merge_pair(
    nodes: &[Node],
    i: u32,
    j: u32,
    cx: &Cx<'_>,
    buffering: bool,
) -> Result<Merged, Diagnostic> {
    let m = cx.model;
    let mut sides = [nodes[i as usize], nodes[j as usize]];
    let mut chains: [Vec<Node>; 2] = [Vec::new(), Vec::new()];
    let top = |k: usize, sides: &[Node; 2], chains: &[Vec<Node>; 2]| {
        *chains[k].last().unwrap_or(&sides[k])
    };
    if buffering {
        for _ in 0..MAX_CHAIN {
            let tops = [top(0, &sides, &chains), top(1, &sides, &chains)];
            let (ta, tb) = (tops[0].above(m).0.tmax, tops[1].above(m).0.tmax);
            let fast = usize::from(ta >= tb);
            let gap = (ta - tb).abs();
            let f = tops[fast];
            let (cell, added) = if f.cell == NO_CELL {
                let (c, _) = pick_cell(m, cx.lim, f.below.cap, f.w);
                (cell_id(c), m.delay(c, f.below.cap))
            } else {
                (0, m.delay(0, m.cells()[usize::from(f.cell)].in_cap_ff))
            };
            if gap < added / 2.0 {
                break;
            }
            if f.cell == NO_CELL {
                // Only a side's own node can lack a cell: a chain buffer always has one.
                sides[fast].cell = cell;
            } else {
                let w = wrap(&f, cell, m);
                chains[fast].push(w);
            }
        }
    }
    let (mut node, _) = join(&top(0, &sides, &chains), &top(1, &sides, &chains), cx)?;
    let mut over = false;
    if buffering && !cx.strong_fits(node.below.cap, node.w) {
        for k in 0..2 {
            let t = top(k, &sides, &chains);
            if t.cell == NO_CELL {
                let (c, _) = pick_cell(m, cx.lim, t.below.cap, t.w);
                sides[k].cell = cell_id(c);
            }
        }
        node = join(&top(0, &sides, &chains), &top(1, &sides, &chains), cx)?.0;
        over = !cx.strong_fits(node.below.cap, node.w);
    }
    node.kids = [i, j];
    Ok(Merged {
        cells: [sides[0].cell, sides[1].cell],
        chains,
        node,
        over,
    })
}

type Indexed = GeomWithData<Rectangle<[i64; 2]>, u32>;

fn boxed(t: &Trr, r: i64) -> AABB<[i64; 2]> {
    AABB::from_corners([t.u0 - r, t.v0 - r], [t.u1 + r, t.v1 + r])
}

/// The partner of least `(cost, ID)` of node `i` among `cands`.
fn best_of(
    nodes: &[Node],
    i: u32,
    cands: impl Iterator<Item = u32>,
    cx: &Cx<'_>,
) -> Result<Option<(i64, u32)>, Diagnostic> {
    let mut best: Option<(i64, u32)> = None;
    for j in cands {
        if j == i {
            continue;
        }
        let (_, cost) = join(&nodes[i as usize], &nodes[j as usize], cx)?;
        if best.is_none_or(|b| (cost, j) < b) {
            best = Some((cost, j));
        }
    }
    Ok(best)
}

/// The partner of least `(cost, ID)` of node `i`, through the index.
fn nearest(
    nodes: &[Node],
    tree: &RTree<Indexed>,
    i: u32,
    cx: &Cx<'_>,
) -> Result<Option<(i64, u32)>, Diagnostic> {
    let me = nodes[i as usize].arc;
    let within = |r: i64| {
        tree.locate_in_envelope_intersecting(boxed(&me, r))
            .map(|g| g.data)
            .filter(move |&j| j != i && nodes[j as usize].arc.dist(&me) <= r)
    };
    let mut r: i64 = 1;
    let first = loop {
        let found = best_of(nodes, i, within(r), cx)?;
        if found.is_some() {
            break found;
        }
        if r > i64::MAX / 8 {
            return Ok(None);
        }
        r *= 4;
    };
    let Some((cost, _)) = first else {
        return Ok(None);
    };
    // A merge costs at least the distance: every better partner lies within `cost`.
    best_of(nodes, i, within(cost), cx)
}

/// Merges the nodes `active` (ascending IDs) of `nodes` into one and returns its ID. With
/// `buffering`, buffers are put on the sides of a merge that would break a limit; the count of
/// merges that still break one is added to `over`.
///
/// # Errors
/// `CTS0101` when two merging regions do not meet (a fault of the merge), `KRN0003` when the
/// job is cancelled and `KRN0002` when its budget is spent.
pub fn greedy(
    nodes: &mut Vec<Node>,
    mut active: Vec<u32>,
    cx: &Cx<'_>,
    buffering: bool,
    over: &mut u32,
) -> Result<u32, Diagnostic> {
    while active.len() > 1 {
        cx.job.check()?;
        let nn: Vec<Option<(i64, u32)>> = if active.len() <= BRUTE {
            let snapshot: &[Node] = nodes;
            let act = &active;
            sc_kernel::try_map(&active, |_, &i| {
                best_of(snapshot, i, act.iter().copied(), cx)
            })?
        } else {
            let tree = RTree::bulk_load(
                active
                    .iter()
                    .map(|&i| {
                        let a = &nodes[i as usize].arc;
                        GeomWithData::new(Rectangle::from_corners([a.u0, a.v0], [a.u1, a.v1]), i)
                    })
                    .collect(),
            );
            let snapshot: &[Node] = nodes;
            sc_kernel::try_map(&active, |_, &i| nearest(snapshot, &tree, i, cx))?
        };
        let pos = |j: u32| active.binary_search(&j).ok();
        let mut pairs: Vec<(u32, u32)> = Vec::new();
        for (k, &i) in active.iter().enumerate() {
            if let Some((_, j)) = nn[k]
                && i < j
                && pos(j).and_then(|kj| nn[kj]).map(|x| x.1) == Some(i)
            {
                pairs.push((i, j));
            }
        }
        if pairs.is_empty() {
            // The pair of least (cost, ID, ID): never reached with a symmetric cost, kept so
            // that every round merges.
            let best = active
                .iter()
                .enumerate()
                .filter_map(|(k, &i)| nn[k].map(|(c, j)| (c, i.min(j), i.max(j))))
                .min();
            let Some((_, i, j)) = best else {
                return Err(Diagnostic::new(
                    INTERNAL,
                    format!("no pair to merge among {} subtrees", active.len()),
                ));
            };
            pairs.push((i, j));
        }
        let snapshot: &[Node] = nodes;
        let merged = sc_kernel::try_map(&pairs, |_, &(i, j)| {
            merge_pair(snapshot, i, j, cx, buffering)
        })?;
        let mut paired = vec![false; active.len()];
        let mut fresh = Vec::with_capacity(pairs.len());
        let next_id = |nodes: &Vec<Node>| {
            u32::try_from(nodes.len())
                .map_err(|_| Diagnostic::new(INTERNAL, "a clock tree has more than 2^32 nodes"))
        };
        for (&(i, j), mut m) in pairs.iter().zip(merged) {
            for (side, (s, c)) in [i, j].into_iter().zip(m.cells).enumerate() {
                nodes[s as usize].cell = c;
                if let Some(k) = pos(s) {
                    paired[k] = true;
                }
                // The delay buffers of the side, each driving the one pushed before it.
                let mut below = s;
                for mut w in std::mem::take(&mut m.chains[side]) {
                    w.kids[0] = below;
                    below = next_id(nodes)?;
                    nodes.push(w);
                }
                m.node.kids[side] = below;
            }
            *over += u32::from(m.over);
            fresh.push(next_id(nodes)?);
            nodes.push(m.node);
        }
        cx.job.charge(pairs.len() as u64)?;
        let mut next: Vec<u32> = active
            .iter()
            .zip(&paired)
            .filter(|&(_, &p)| !p)
            .map(|(&i, _)| i)
            .collect();
        next.extend(fresh);
        active = next;
    }
    active
        .first()
        .copied()
        .ok_or_else(|| Diagnostic::new(INTERNAL, "nothing to merge"))
}
