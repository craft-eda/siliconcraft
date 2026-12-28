//! Prim-Dijkstra spanning tree on a rectilinear spanning graph, with edge-overlap
//! Steinerisation, for high-degree nets.
//!
//! Alpert, Chow, Han, Kahng, Li, Liu, Venkatesh, "Prim-Dijkstra Revisited: Achieving Superior
//! Timing-driven Routing Trees", ISPD 2018, pp10-17, doi 10.1145/3177540.3178239 (PD18).
//! Zhou, Shenoy, Nicholls, "Efficient minimum spanning tree construction without Delaunay
//! triangulation", Information Processing Letters 81(5):271-276, 2002, doi
//! 10.1016/S0020-0190(01)00232-0 (ZSN02).
//!
//! The tree grows from the driver. Each step adds the sink `v` and the tree node `u` that
//! minimise `alpha * l(u) + d(u, v)` (PD18 section 3, equation 1, p12), where `l(u)` is the
//! path length from the driver and `d` the Manhattan distance. `alpha = 0` is Prim's minimum
//! spanning tree and `alpha = 1` is Dijkstra's shortest-path tree. Ties go to the lower pin
//! ID, first of the sink, then of the tree node.
//!
//! The pairs `(u, v)` are the edges of a rectilinear spanning graph, not all pairs: each point is
//! joined to its nearest neighbour in each of the eight octants (ZSN02 section 3, the sweep of
//! Fig. 5 run for all eight octants and without the reduction of Fig. 4, so a point keeps an edge
//! to every point whose octant nearest neighbour it is). The graph has at most `8n` edges. Its
//! first four octants alone contain a rectilinear minimum spanning tree (ZSN02 theorem 3), so
//! `alpha = 0` gives a minimum spanning tree; the other four give `alpha > 0` the nearest
//! neighbours below each point (measured on the design page `design/timing/steiner-trees`). For
//! `alpha > 0` the graph need not hold the tree that all pairs would give: a sink can only hang
//! from a graph neighbour. PD18 section 4 (p12) sparsifies with the empty-rectangle
//! neighbours, which keep every Manhattan shortest path but are `Theta(n^2)` in the worst case.
//! The growth is Prim's algorithm with a binary heap on the graph (PD18 section 4, p12): `O(n log
//! n)` for the sweep and the growth. The Steinerisation at a node grows with the square of its
//! tree degree.
//!
//! Points that share a place or a coordinate are put in general position by a symbolic
//! perturbation by their canonical index, so the octants never share a point and the sweep needs
//! no special case.
//!
//! The spanning tree becomes a Steiner tree by removing the overlap of edges at each node, leaves
//! first. That step is our own formulation, not HVW (see `Graph::steinerize_at`); it is sound by
//! the properties stated there. The two passes are `proposed`, not measured. The flip step PD-II
//! and the detour-aware step DAS of PD18 are not implemented.

use std::cmp::{Ordering, Reverse};
use std::collections::{BTreeMap, BinaryHeap};

use super::flute::Ctx;
use super::raw::{Graph, P, Raw, dist, id32};

/// The tree of `pts` rooted at `root`. `pts[i].id` is `i`; `uid[i]` is the pin ID that breaks
/// ties.
pub(super) fn tree(pts: &[P], uid: &[u32], root: usize, alpha: f64, ctx: &mut Ctx<'_>) -> Raw {
    let adj = spanning_graph(pts, ctx);
    let (parent, order) = grow(pts, uid, root, alpha, &adj, ctx);
    steinerize(pts, &parent, &order, ctx)
}

/// `ceil(log2(n + 1))`: the work units of one heap or search tree operation on `n` items.
fn lg(n: usize) -> u64 {
    u64::from(64 - n.leading_zeros())
}

/// Undirected edges as adjacency lists in one array: the neighbours of `v` are
/// `to[start[v]..start[v + 1]]`, in increasing order.
pub(super) struct Csr {
    start: Vec<u32>,
    to: Vec<u32>,
}

impl Csr {
    /// The graph of `n` nodes with the edges `(a, b)`, `a < b`, sorted and without repeats.
    pub(super) fn of_edges(n: usize, edges: &[(u32, u32)]) -> Self {
        let mut deg = vec![0_u32; n + 1];
        for &(a, b) in edges {
            deg[a as usize + 1] += 1;
            deg[b as usize + 1] += 1;
        }
        for i in 0..n {
            deg[i + 1] += deg[i];
        }
        let mut fill = deg.clone();
        let mut to = vec![0_u32; 2 * edges.len()];
        // The edges are sorted, so each list comes out in increasing order: first the smaller
        // neighbours `a` of the edges `(a, v)`, by `a`, then the larger ones `b` of `(v, b)`.
        for &(a, b) in edges {
            to[fill[b as usize] as usize] = a;
            fill[b as usize] += 1;
        }
        for &(a, b) in edges {
            to[fill[a as usize] as usize] = b;
            fill[a as usize] += 1;
        }
        debug_assert!(
            (0..n).all(|v| to[deg[v] as usize..deg[v + 1] as usize].is_sorted()),
            "adjacency lists in increasing order"
        );
        Self { start: deg, to }
    }

    fn of(&self, v: usize) -> &[u32] {
        &self.to[self.start[v] as usize..self.start[v + 1] as usize]
    }

    /// The number of undirected edges.
    #[cfg(test)]
    pub(super) fn edges(&self) -> usize {
        self.to.len() / 2
    }
}

/// A coordinate `v + e1 * eps + e2 * eps^2` for an infinitesimal `eps`, packed so that the order
/// of the integers is the order of the perturbed values. `|v| < 2^34` and `|e1|, |e2| < 2^36`
/// for every sum and difference of two packed values, so the fields never overlap.
fn pk(v: i64, e1: i64, e2: i64) -> i128 {
    i128::from(v) * (1_i128 << 80) + i128::from(e1) * (1_i128 << 40) + i128::from(e2)
}

/// The rectilinear spanning graph of `pts` (ZSN02 section 3), with the nearest neighbour of each
/// point in each of the eight octants.
///
/// Point `i` is perturbed to `(x + i eps, y + i eps^2)`. Then no two points share an `x`, a `y`,
/// an `x + y` or an `x - y`, and every point lies strictly inside one octant of every other.
/// Each of the eight sweeps maps one octant to `R1 = {x >= xs, x - y < xs - ys}` by a symmetry
/// of the Manhattan metric: the identity (north-northeast), the swap of `x` and `y`
/// (east-northeast), the mirror `x -> -x` (north-northwest) and the rotation `(x, y) -> (y, -x)`
/// (west-northwest), and each of them followed by the point reflection `(x, y) -> (-x, -y)` for
/// the four octants of the lower half plane. The first four already give a spanning graph
/// (ZSN02 observation 1 and theorem 3); the other four add the nearest neighbours below each
/// point, which Prim-Dijkstra uses when `alpha > 0`.
///
/// The sweep visits the points by increasing `x + y`. The active set holds the points whose
/// nearest neighbour in `R1` is not found yet, keyed by `x`; by ZSN02 lemma 3 their `x - y` grows
/// with `x`. The active points that have `p` in their `R1` are those left of `p` with
/// `x - y > xp - yp`: a run that ends at the first active point left of `p`. Each is joined to
/// `p`, its nearest neighbour in `R1` because no point of `R1` comes earlier in the sweep, and
/// leaves the set. Each point enters and leaves the set once per sweep: `O(n log n)`.
pub(super) fn spanning_graph(pts: &[P], ctx: &mut Ctx<'_>) -> Csr {
    let n = pts.len();
    let mut edges: Vec<(u32, u32)> = Vec::with_capacity(8 * n);
    let base = |i: usize| {
        let k = i64::from(id32(i));
        (pk(i64::from(pts[i].x), k, 0), pk(i64::from(pts[i].y), 0, k))
    };
    let mut by_sum: Vec<(i128, u32)> = Vec::with_capacity(n);
    // Frames 0, 1 and their reflections 4, 5 share `x + y` up to its sign, and so do 2, 3, 6
    // and 7: one sort per group, reversed for the reflections (ZSN02 Fig. 5 sweeps two octants
    // per sort).
    for frame in [0, 1, 4, 5, 2, 3, 6, 7] {
        let xy = |i: usize| {
            let (x, y) = base(i);
            let (x, y) = match frame % 4 {
                0 => (x, y),
                1 => (y, x),
                2 => (-x, y),
                _ => (y, -x),
            };
            if frame < 4 { (x, y) } else { (-x, -y) }
        };
        match frame {
            0 | 2 => {
                by_sum.clear();
                by_sum.extend((0..n).map(|i| {
                    let (x, y) = xy(i);
                    (x + y, id32(i))
                }));
                by_sum.sort_unstable();
                ctx.work += n as u64 * lg(n);
            }
            4 | 6 => {
                by_sum.reverse();
                for e in &mut by_sum {
                    e.0 = -e.0;
                }
                ctx.work += n as u64;
            }
            _ => {}
        }
        debug_assert!(
            by_sum.is_sorted()
                && by_sum.iter().all(|&(sum, i)| {
                    let (x, y) = xy(i as usize);
                    x + y == sum
                }),
            "the points in the order of x + y of frame {frame}"
        );
        let mut active: BTreeMap<i128, u32> = BTreeMap::new();
        for &(_, p) in &by_sum {
            let (xp, yp) = xy(p as usize);
            loop {
                ctx.work += lg(active.len());
                let Some((&xs, &s)) = active.range(..xp).next_back() else {
                    break;
                };
                let (_, ys) = xy(s as usize);
                if xs - ys <= xp - yp {
                    break;
                }
                edges.push((s.min(p), s.max(p)));
                active.remove(&xs);
            }
            active.insert(xp, p);
        }
    }
    edges.sort_unstable();
    edges.dedup();
    ctx.work += edges.len() as u64 * lg(edges.len());
    Csr::of_edges(n, &edges)
}

/// A heap key: `f64` ordered by `total_cmp`.
#[derive(Clone, Copy, PartialEq)]
struct Key(f64);

impl Eq for Key {}

impl PartialOrd for Key {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Key {
    fn cmp(&self, other: &Self) -> Ordering {
        self.0.total_cmp(&other.0)
    }
}

/// Prim-Dijkstra on the graph `adj` with a binary heap: the parent of each node and the order
/// in which the nodes join the tree. The heap holds `(key, pin ID, node)`; an entry whose key is
/// no longer that of its node, or whose node is in the tree, is skipped when it comes out.
pub(super) fn grow(
    pts: &[P],
    uid: &[u32],
    root: usize,
    alpha: f64,
    adj: &Csr,
    ctx: &mut Ctx<'_>,
) -> (Vec<usize>, Vec<usize>) {
    let n = pts.len();
    let mut in_tree = vec![false; n];
    let mut key = vec![f64::INFINITY; n];
    let mut parent = vec![root; n];
    // The path length from the driver of the nodes in the tree.
    let mut path = vec![0_i64; n];
    let mut order = Vec::with_capacity(n);
    let mut heap = BinaryHeap::new();
    key[root] = 0.0;
    heap.push(Reverse((Key(0.0), uid[root], id32(root))));
    while let Some(Reverse((Key(k), _, v))) = heap.pop() {
        ctx.work += lg(heap.len());
        let v = v as usize;
        if in_tree[v] || k.total_cmp(&key[v]) != Ordering::Equal {
            continue;
        }
        in_tree[v] = true;
        order.push(v);
        if v != root {
            path[v] = path[parent[v]] + dist(pts[parent[v]], pts[v]);
        }
        // `l` is below 2^53, so the product is exact enough to compare.
        #[allow(clippy::cast_precision_loss)]
        let l = alpha * path[v] as f64;
        for &w in adj.of(v) {
            let w = w as usize;
            ctx.work += 1;
            if in_tree[w] {
                continue;
            }
            #[allow(clippy::cast_precision_loss)]
            let cand = l + dist(pts[v], pts[w]) as f64;
            match cand.total_cmp(&key[w]) {
                Ordering::Less => {
                    key[w] = cand;
                    parent[w] = v;
                    heap.push(Reverse((Key(cand), uid[w], id32(w))));
                    ctx.work += lg(heap.len());
                }
                Ordering::Equal if uid[v] < uid[parent[w]] => parent[w] = v,
                _ => {}
            }
        }
    }
    // The graph spans the points (ZSN02 theorem 3), so every point is reached.
    debug_assert_eq!(order.len(), n, "the spanning graph is connected");
    (parent, order)
}

/// The spanning tree `parent` (in the join order `order`) made a Steiner tree.
pub(super) fn steinerize(pts: &[P], parent: &[usize], order: &[usize], ctx: &mut Ctx<'_>) -> Raw {
    let n = pts.len();
    let mut g = Graph {
        nodes: pts.to_vec(),
        adj: vec![Vec::new(); n],
    };
    for &w in order.iter().skip(1) {
        g.adj[w].push(id32(parent[w]));
        g.adj[parent[w]].push(id32(w));
    }
    // Leaves first; a second pass picks up what the first one made possible.
    for _ in 0..2 {
        for &u in order.iter().rev() {
            ctx.work += g.steinerize_at(u);
        }
    }
    g.into_raw()
}

/// [`tree`] with [`grow_dense`] in place of the graph: the reference of the measurement.
#[cfg(test)]
pub(super) fn tree_dense(
    pts: &[P],
    uid: &[u32],
    root: usize,
    alpha: f64,
    ctx: &mut Ctx<'_>,
) -> Raw {
    let (parent, order) = grow_dense(pts, uid, root, alpha, ctx);
    steinerize(pts, &parent, &order, ctx)
}

/// Prim-Dijkstra over all pairs: each step scans every node, `O(n^2)`. The reference that the
/// tests and the measurement compare the graph with; not used by [`tree`].
#[cfg(test)]
pub(super) fn grow_dense(
    pts: &[P],
    uid: &[u32],
    root: usize,
    alpha: f64,
    ctx: &mut Ctx<'_>,
) -> (Vec<usize>, Vec<usize>) {
    let n = pts.len();
    let mut in_tree = vec![false; n];
    let mut key = vec![f64::INFINITY; n];
    let mut parent = vec![root; n];
    let mut path = vec![0_i64; n];
    let mut order = Vec::with_capacity(n);
    let mut v = root;
    for step in 0..n {
        in_tree[v] = true;
        order.push(v);
        if step > 0 {
            path[v] = path[parent[v]] + dist(pts[parent[v]], pts[v]);
        }
        #[allow(clippy::cast_precision_loss)]
        let l = alpha * path[v] as f64;
        let mut next: Option<usize> = None;
        for w in 0..n {
            if in_tree[w] {
                continue;
            }
            #[allow(clippy::cast_precision_loss)]
            let cand = l + dist(pts[v], pts[w]) as f64;
            let take = match cand.total_cmp(&key[w]) {
                Ordering::Less => true,
                Ordering::Equal => uid[v] < uid[parent[w]],
                Ordering::Greater => false,
            };
            if take {
                key[w] = cand;
                parent[w] = v;
            }
            let better = next.is_none_or(|b| match key[w].total_cmp(&key[b]) {
                Ordering::Less => true,
                Ordering::Equal => uid[w] < uid[b],
                Ordering::Greater => false,
            });
            if better {
                next = Some(w);
            }
        }
        ctx.work += n as u64;
        match next {
            Some(w) => v = w,
            None => break,
        }
    }
    (parent, order)
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::super::flute::{Ctx, DEFAULT_DELTA_DEN};
    use super::super::lut::Lut;
    use super::super::raw::{P, dist, id32};
    use super::{Csr, grow, grow_dense, spanning_graph};

    fn ctx() -> Ctx<'static> {
        Ctx {
            lut: Lut::load().expect("the embedded tables parse"),
            delta_den: DEFAULT_DELTA_DEN,
            work: 0,
        }
    }

    /// The points in canonical order (`(x, y, pin ID)`, as `steiner` sorts them) and their pin
    /// IDs; pin `i` of the input has ID `7 * i + 1`.
    fn canon(xy: &[(i32, i32)]) -> (Vec<P>, Vec<u32>) {
        let mut v: Vec<(i32, i32, u32)> = xy
            .iter()
            .enumerate()
            .map(|(i, &(x, y))| (x, y, 7 * id32(i) + 1))
            .collect();
        v.sort_unstable();
        let pts = v
            .iter()
            .enumerate()
            .map(|(i, &(x, y, _))| P { x, y, id: id32(i) })
            .collect();
        (pts, v.iter().map(|t| t.2).collect())
    }

    /// `SplitMix64`.
    fn next(s: &mut u64) -> u64 {
        *s = s.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = *s;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    fn random(seed: u64, pins: usize, range: i32) -> Vec<(i32, i32)> {
        let mut state = seed;
        let span = u64::try_from(range).unwrap();
        let mut coord = || i32::try_from(next(&mut state) % span).unwrap();
        (0..pins).map(|_| (coord(), coord())).collect()
    }

    /// The length of the spanning tree `parent`, checking that it spans every point.
    fn length(pts: &[P], parent: &[usize], order: &[usize]) -> i64 {
        assert_eq!(order.len(), pts.len(), "every point joins the tree");
        order
            .iter()
            .skip(1)
            .map(|&w| dist(pts[w], pts[parent[w]]))
            .sum()
    }

    /// Nets where many points share a coordinate, a place or a diagonal: a row, a column, a
    /// grid, one place, the two antidiagonals of ZSN02 Fig. 1 and a diamond.
    fn degenerate() -> Vec<Vec<(i32, i32)>> {
        let mut nets = vec![
            (0..40).map(|i| (3 * i, 5)).collect::<Vec<_>>(),
            (0..40).map(|i| (-2, i * i)).collect(),
            (0..64).map(|i| (i % 8 * 10, i / 8 * 10)).collect(),
            vec![(4, 4); 30],
        ];
        let mut anti: Vec<(i32, i32)> = (0..20).map(|i| (i, 20 - i)).collect();
        anti.extend((0..20).map(|i| (-i, i - 20)));
        nets.push(anti);
        let mut diamond = vec![(0, 0)];
        for i in 0..10 {
            diamond.extend([(i, 10 - i), (10 - i, -i), (-i, i - 10), (i - 10, i)]);
        }
        nets.push(diamond);
        nets
    }

    /// The graph holds a minimum spanning tree (ZSN02 theorem 3): Prim on it at `alpha = 0`
    /// is as short as Prim over all pairs, and it has at most eight edges per point.
    fn assert_spanning(xy: &[(i32, i32)]) {
        let (pts, uid) = canon(xy);
        let mut cx = ctx();
        let graph = spanning_graph(&pts, &mut cx);
        assert!(graph.edges() <= 8 * pts.len(), "{} edges", graph.edges());
        let sparse = grow(&pts, &uid, 0, 0.0, &graph, &mut cx);
        let dense = grow_dense(&pts, &uid, 0, 0.0, &mut cx);
        assert_eq!(
            length(&pts, &sparse.0, &sparse.1),
            length(&pts, &dense.0, &dense.1),
            "{xy:?}"
        );
    }

    #[test]
    fn degenerate_nets_keep_a_minimum_spanning_tree() {
        for net in degenerate() {
            assert_spanning(&net);
        }
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(300))]

        #[test]
        fn spanning_graph_holds_a_minimum_spanning_tree(
            seed in any::<u64>(),
            n in 1_usize..300,
            range in prop_oneof![Just(3_i32), Just(8), Just(100), Just(1_000_000)],
        ) {
            assert_spanning(&random(seed, n, range));
        }

        #[test]
        fn every_point_is_joined_to_its_nearest_point_in_each_octant(
            seed in any::<u64>(),
            n in 2_usize..200,
        ) {
            // Distinct x, y, x + y and x - y: every point is inside one octant of each other.
            let xy = random(seed, n, 1_000_000);
            let distinct = |f: &dyn Fn(&(i32, i32)) -> i32| {
                let mut v: Vec<i32> = xy.iter().map(f).collect();
                v.sort_unstable();
                v.windows(2).all(|w| w[0] != w[1])
            };
            prop_assume!(
                distinct(&|p| p.0)
                    && distinct(&|p| p.1)
                    && distinct(&|p| p.0 + p.1)
                    && distinct(&|p| p.0 - p.1)
            );
            let (pts, _) = canon(&xy);
            let graph = spanning_graph(&pts, &mut ctx());
            for (s, ps) in pts.iter().enumerate() {
                let mut best: [Option<i64>; 8] = [None; 8];
                let octant = |q: &P| {
                    let (dx, dy) = (q.x - ps.x, q.y - ps.y);
                    usize::from(dx < 0) * 4 + usize::from(dy < 0) * 2 + usize::from(dx.abs() < dy.abs())
                };
                for q in pts.iter().filter(|q| q.id != ps.id) {
                    let (o, d) = (octant(q), dist(*ps, *q));
                    best[o] = Some(best[o].map_or(d, |b| b.min(d)));
                }
                for (o, b) in best.iter().enumerate() {
                    let Some(b) = *b else { continue };
                    prop_assert!(
                        graph.of(s).iter().any(|&q| {
                            let q = &pts[q as usize];
                            octant(q) == o && dist(*ps, *q) == b
                        }),
                        "point {s} lacks its nearest point in octant {o}"
                    );
                }
            }
        }

        #[test]
        fn heap_growth_over_all_pairs_is_the_dense_growth(
            seed in any::<u64>(),
            n in 1_usize..60,
            range in prop_oneof![Just(4_i32), Just(1000)],
            alpha in prop_oneof![Just(0.0_f64), Just(0.45), Just(1.0)],
        ) {
            // With every pair an edge, the heap must pick the same sink and parent as the scan.
            let (pts, uid) = canon(&random(seed, n, range));
            let mut all = Vec::new();
            for a in 0..pts.len() {
                for b in a + 1..pts.len() {
                    all.push((id32(a), id32(b)));
                }
            }
            let g = Csr::of_edges(pts.len(), &all);
            let mut c = ctx();
            let root = usize::try_from(seed % n as u64).unwrap();
            prop_assert_eq!(
                grow(&pts, &uid, root, alpha, &g, &mut c),
                grow_dense(&pts, &uid, root, alpha, &mut c)
            );
        }
    }
}
