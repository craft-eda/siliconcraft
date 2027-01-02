//! The critical cells of the Vt swap at the end of the setup repair: the cells in the fan-in
//! cones of the worst endpoints \[@openroad-rsz-setup-code\] (`SetupCritVtSwapPolicy.cc`:
//! `traverseFaninCone`).
//!
//! The cone of an endpoint is walked backward, worst slack first, through the vertices whose
//! slack is below the margin; each cell reached counts when its worst output slack is below the
//! margin and a Vt swap exists for it. An endpoint contributes at most [`PER_ENDPOINT`] cells and
//! a vertex is walked once for all endpoints. At most [`ENDPOINTS`] endpoints are walked.
//!
//! Serial and inherently ordered: the cells are found in the order the swaps are made (a swap
//! can be refused for its capacitance depending on those before it). The cost is the vertices
//! below the margin in the cones, at most [`ENDPOINTS`] times [`PER_ENDPOINT`] cells found.

use std::cmp::Reverse;
use std::collections::{BTreeSet, BinaryHeap};

use craft_core::id::InstId;

/// The most endpoints walked (`kMaxCritEndpoints`).
pub const ENDPOINTS: usize = 100;

/// The most cells one endpoint contributes (`kMaxCritInstancesPerEndpoint`).
pub const PER_ENDPOINT: usize = 50;

/// The graph the cone is walked on.
pub trait Cone {
    /// The vertices at the other end of the timed arcs that end at `v`, no check arcs, no arcs
    /// that start a path at a register clock pin.
    fn fanin(&self, v: u32) -> Vec<u32>;
    /// The worst late slack at `v` in ps; infinity for none.
    fn slack(&self, v: u32) -> f64;
    /// The cell at vertex `v` that has a Vt swap and its worst output slack in ps.
    fn swappable(&mut self, v: u32) -> Option<(InstId, f64)>;
}

/// The cells found so far and the vertices walked.
#[derive(Debug, Default)]
pub struct Found {
    visited: BTreeSet<u32>,
    seen: BTreeSet<InstId>,
    /// The cells in the order they were found.
    pub insts: Vec<InstId>,
}

/// The slack in fs, so the order of the walk is exact.
#[allow(clippy::cast_possible_truncation, reason = "a slack in fs")]
fn fs(ps: f64) -> i64 {
    (ps * 1000.0).round() as i64
}

/// Walks the cone of `endpoint`: worst slack first, until [`PER_ENDPOINT`] cells are found.
pub fn walk(found: &mut Found, g: &mut impl Cone, endpoint: u32, margin_ps: f64) {
    if !found.visited.insert(endpoint) {
        return;
    }
    let mut heap = BinaryHeap::new();
    heap.push(Reverse((fs(g.slack(endpoint)), endpoint)));
    let mut count = 0;
    while count < PER_ENDPOINT
        && let Some(Reverse((_, v))) = heap.pop()
    {
        if let Some((inst, slack)) = g.swappable(v)
            && slack < margin_ps
            && found.seen.insert(inst)
        {
            found.insts.push(inst);
            count += 1;
        }
        for f in g.fanin(v) {
            if found.visited.contains(&f) {
                continue;
            }
            let s = g.slack(f);
            if s < margin_ps {
                heap.push(Reverse((fs(s), f)));
                found.visited.insert(f);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A graph of vertices `0..n`, each with a slack, fan-in vertices and a cell (the cell id is
    /// the vertex, its slack the slack of the vertex).
    struct G {
        slack: Vec<f64>,
        fanin: Vec<Vec<u32>>,
    }

    impl Cone for G {
        fn fanin(&self, v: u32) -> Vec<u32> {
            self.fanin[v as usize].clone()
        }
        fn slack(&self, v: u32) -> f64 {
            self.slack[v as usize]
        }
        fn swappable(&mut self, v: u32) -> Option<(InstId, f64)> {
            Some((InstId::new(v), self.slack[v as usize]))
        }
    }

    fn ids(f: &Found) -> Vec<u32> {
        f.insts.iter().map(|i| i.raw()).collect()
    }

    #[test]
    fn the_cone_is_walked_worst_slack_first() {
        // 0 is the endpoint; 1 and 2 feed it, 3 feeds 1 and has the worst slack.
        let mut g = G {
            slack: vec![-1.0, -5.0, -3.0, -9.0],
            fanin: vec![vec![1, 2], vec![3], vec![], vec![]],
        };
        let mut f = Found::default();
        walk(&mut f, &mut g, 0, 0.0);
        assert_eq!(ids(&f), vec![0, 1, 3, 2]);
    }

    #[test]
    fn a_vertex_at_or_above_the_margin_is_not_walked_and_its_cone_is_cut() {
        let mut g = G {
            slack: vec![-1.0, 2.0, -3.0],
            fanin: vec![vec![1], vec![2], vec![]],
        };
        let mut f = Found::default();
        walk(&mut f, &mut g, 0, 0.0);
        assert_eq!(ids(&f), vec![0]);
    }

    #[test]
    fn an_endpoint_gives_at_most_fifty_cells() {
        let n = 60;
        let mut g = G {
            slack: (0..n).map(|i| -f64::from(i) - 1.0).collect(),
            fanin: (0..n)
                .map(|i| if i + 1 < n { vec![i + 1] } else { vec![] })
                .collect(),
        };
        let mut f = Found::default();
        walk(&mut f, &mut g, 0, 0.0);
        assert_eq!(f.insts.len(), PER_ENDPOINT);
    }

    #[test]
    fn a_vertex_is_walked_once_for_all_endpoints() {
        let mut g = G {
            slack: vec![-1.0, -2.0, -3.0],
            fanin: vec![vec![2], vec![2], vec![]],
        };
        let mut f = Found::default();
        walk(&mut f, &mut g, 0, 0.0);
        walk(&mut f, &mut g, 1, 0.0);
        assert_eq!(ids(&f), vec![0, 2, 1]);
        // The same endpoint again adds nothing.
        walk(&mut f, &mut g, 0, 0.0);
        assert_eq!(f.insts.len(), 3);
    }
}
