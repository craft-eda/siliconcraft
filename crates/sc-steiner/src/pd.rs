//! Prim-Dijkstra spanning tree with edge-overlap Steinerisation, for high-degree nets.
//!
//! Alpert, Chow, Han, Kahng, Li, Liu, Venkatesh, "Prim-Dijkstra Revisited: Achieving Superior
//! Timing-driven Routing Trees", ISPD 2018, pp10-17, doi 10.1145/3177540.3178239 (PD18).
//!
//! The tree grows from the driver. Each step adds the sink `v` and the tree node `u` that
//! minimise `alpha * l(u) + d(u, v)` (PD18 section 3, equation 1, p12), where `l(u)` is the
//! path length from the driver and `d` the Manhattan distance. `alpha = 0` is Prim's minimum
//! spanning tree and `alpha = 1` is Dijkstra's shortest-path tree. Ties go to the lower pin
//! ID, first of the sink, then of the tree node. The spanning tree becomes a Steiner tree by
//! removing the overlap of edges at each node, leaves first. That step is our own formulation,
//! not HVW (see `Graph::steinerize_at`); it is sound by the properties stated there. The two
//! passes are `proposed`, not measured.
//!
//! The flip step PD-II and the detour-aware step DAS of the paper are not implemented, and
//! the sparsified neighbour graph is not used: each step scans all nodes, so a net of `n`
//! pins takes `O(n^2)` work.

use std::cmp::Ordering;

use super::flute::Ctx;
use super::raw::{Graph, P, Raw, dist, id32};

/// The tree of `pts` rooted at `root`. `pts[i].id` is `i`; `uid[i]` is the pin ID that breaks
/// ties.
pub(super) fn tree(pts: &[P], uid: &[u32], root: usize, alpha: f64, ctx: &mut Ctx<'_>) -> Raw {
    let n = pts.len();
    let mut in_tree = vec![false; n];
    let mut key = vec![f64::INFINITY; n];
    let mut parent = vec![root; n];
    // The path length from the driver of the nodes in the tree.
    let mut path = vec![0_i64; n];
    let mut order = Vec::with_capacity(n);
    let mut v = root;
    for step in 0..n {
        in_tree[v] = true;
        order.push(v);
        if step > 0 {
            path[v] = path[parent[v]] + dist(pts[parent[v]], pts[v]);
        }
        // `l` is below 2^53, so the product is exact enough to compare.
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
