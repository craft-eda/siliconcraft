//! The working form of a tree while it is built: points and undirected edges.
//!
//! A node is a pin (it carries its canonical index as `id`), a bridge point or a Steiner point.
//! A bridge point is a corner point where net breaking joins two sub-nets; it is a terminal of
//! both sub-nets until they are joined. Builders return a [`Raw`]; [`Raw::coalesce`] and
//! [`Raw::prune`] bring it to the form that `root` numbers.

use std::collections::BTreeMap;

/// The `id` of a Steiner point.
pub(super) const VIRT: u32 = u32::MAX;
/// The `id` of a bridge point: a terminal that is merged with the point at its place.
pub(super) const BRIDGE: u32 = u32::MAX - 1;

/// A point of a net being built. `id` is the pin's canonical index, or [`VIRT`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct P {
    pub x: i32,
    pub y: i32,
    pub id: u32,
}

impl P {
    pub(super) fn virt(x: i32, y: i32) -> Self {
        Self { x, y, id: VIRT }
    }

    pub(super) fn bridge(x: i32, y: i32) -> Self {
        Self { x, y, id: BRIDGE }
    }

    /// True for a pin; false for a bridge point and a Steiner point, which are identified by
    /// their place.
    pub(super) fn is_pin(self) -> bool {
        self.id < BRIDGE
    }

    pub(super) fn xy(self) -> (i32, i32) {
        (self.x, self.y)
    }

    /// The order that makes the build independent of the input order.
    pub(super) fn key(self) -> (i32, i32, u32) {
        (self.x, self.y, self.id)
    }
}

/// The Manhattan distance of two points.
pub(super) fn dist(a: P, b: P) -> i64 {
    (i64::from(a.x) - i64::from(b.x)).abs() + (i64::from(a.y) - i64::from(b.y)).abs()
}

/// Nodes and undirected edges. An edge is a pair of node indices.
#[derive(Clone, Debug, Default)]
pub(super) struct Raw {
    pub nodes: Vec<P>,
    pub edges: Vec<(u32, u32)>,
}

/// Index as `usize`; node counts fit `u32` by construction.
fn ix(i: u32) -> usize {
    i as usize
}

/// Node index as `u32`. A net never has 2^32 nodes.
pub(super) fn id32(i: usize) -> u32 {
    u32::try_from(i).unwrap_or(u32::MAX)
}

impl Raw {
    pub(super) fn single(p: P) -> Self {
        Self {
            nodes: vec![p],
            edges: Vec::new(),
        }
    }

    /// The total Manhattan length of the edges.
    pub(super) fn length(&self) -> i64 {
        self.edges
            .iter()
            .map(|&(a, b)| dist(self.nodes[ix(a)], self.nodes[ix(b)]))
            .sum()
    }

    /// The union of two trees, not yet joined: see [`Raw::coalesce`].
    pub(super) fn union(mut self, other: &Raw) -> Raw {
        let off = id32(self.nodes.len());
        self.nodes.extend_from_slice(&other.nodes);
        self.edges
            .extend(other.edges.iter().map(|&(a, b)| (a + off, b + off)));
        self
    }

    /// The node that is `p`: the same pin, or for a bridge point or Steiner point the node at
    /// its place (a bridge point may have been merged into a pin there).
    pub(super) fn find(&self, p: P) -> Option<usize> {
        if p.is_pin() {
            self.nodes.iter().position(|q| q.id == p.id)
        } else {
            self.nodes
                .iter()
                .position(|q| q.xy() == p.xy() && !q.is_pin())
                .or_else(|| self.nodes.iter().position(|q| q.xy() == p.xy()))
        }
    }

    /// Merges nodes that are the same: one pin that two trees share, and Steiner points that
    /// lie on a pin or on another Steiner point. Then keeps a minimum spanning forest of the
    /// edges (shortest first, ties by node order), which only drops an edge that closes a
    /// cycle, so a tree stays as it is.
    pub(super) fn coalesce(&mut self) {
        let n = self.nodes.len();
        let mut map = vec![u32::MAX; n];
        let mut nodes: Vec<P> = Vec::with_capacity(n);
        let mut by_id: BTreeMap<u32, u32> = BTreeMap::new();
        let mut pin_at: BTreeMap<(i32, i32), u32> = BTreeMap::new();
        for (i, p) in self.nodes.iter().enumerate() {
            if !p.is_pin() {
                continue;
            }
            let j = *by_id.entry(p.id).or_insert_with(|| {
                nodes.push(*p);
                id32(nodes.len() - 1)
            });
            map[i] = j;
            let e = pin_at.entry(p.xy()).or_insert(j);
            if nodes[ix(j)].id < nodes[ix(*e)].id {
                *e = j;
            }
        }
        let mut virt_at: BTreeMap<(i32, i32), u32> = BTreeMap::new();
        for (i, p) in self.nodes.iter().enumerate() {
            if p.is_pin() {
                continue;
            }
            map[i] = if let Some(&j) = pin_at.get(&p.xy()) {
                j
            } else {
                let j = *virt_at.entry(p.xy()).or_insert_with(|| {
                    nodes.push(*p);
                    id32(nodes.len() - 1)
                });
                // A bridge point stays a terminal when it meets a Steiner point.
                if p.id == BRIDGE {
                    nodes[ix(j)].id = BRIDGE;
                }
                j
            };
        }
        let mut edges: Vec<(u32, u32)> = self
            .edges
            .iter()
            .map(|&(a, b)| (map[ix(a)], map[ix(b)]))
            .filter(|&(a, b)| a != b)
            .map(|(a, b)| (a.min(b), a.max(b)))
            .collect();
        edges.sort_unstable();
        edges.dedup();
        // Kruskal: the shortest edges first.
        edges.sort_by_key(|&(a, b)| (dist(nodes[ix(a)], nodes[ix(b)]), a, b));
        let mut dsu = Dsu::new(nodes.len());
        edges.retain(|&(a, b)| dsu.union(ix(a), ix(b)));
        edges.sort_unstable();
        self.nodes = nodes;
        self.edges = edges;
    }

    /// The neighbours of each node, in edge order.
    pub(super) fn adjacency(&self) -> Vec<Vec<u32>> {
        let mut adj = vec![Vec::new(); self.nodes.len()];
        for &(a, b) in &self.edges {
            adj[ix(a)].push(b);
            adj[ix(b)].push(a);
        }
        adj
    }

    /// Removes Steiner points of degree 0, 1 and 2. A degree-2 point is replaced by the edge
    /// between its neighbours, which by the triangle inequality is no longer (KR92 section
    /// III-A, p898).
    pub(super) fn prune(&mut self) {
        let n = self.nodes.len();
        let mut adj = self.adjacency();
        let mut alive = vec![true; n];
        let mut work: Vec<usize> = (0..n).filter(|&i| self.nodes[i].id == VIRT).collect();
        while let Some(v) = work.pop() {
            if !alive[v] || adj[v].len() > 2 {
                continue;
            }
            alive[v] = false;
            let nb = std::mem::take(&mut adj[v]);
            for &u in &nb {
                adj[ix(u)].retain(|&w| ix(w) != v);
            }
            if let [a, b] = nb[..] {
                adj[ix(a)].push(b);
                adj[ix(b)].push(a);
            }
            for &u in &nb {
                if self.nodes[ix(u)].id == VIRT {
                    work.push(ix(u));
                }
            }
        }
        let mut new_ix = vec![u32::MAX; n];
        let mut nodes = Vec::with_capacity(n);
        for i in 0..n {
            if alive[i] {
                new_ix[i] = id32(nodes.len());
                nodes.push(self.nodes[i]);
            }
        }
        let mut edges = Vec::with_capacity(nodes.len());
        for (a, list) in adj.iter().enumerate() {
            for &b in list {
                if a < ix(b) {
                    edges.push((new_ix[a], new_ix[ix(b)]));
                }
            }
        }
        edges.sort_unstable();
        self.nodes = nodes;
        self.edges = edges;
    }
}

/// Union-find with path halving, for Kruskal.
pub(super) struct Dsu(Vec<u32>);

impl Dsu {
    pub(super) fn new(n: usize) -> Self {
        Self((0..n).map(id32).collect())
    }

    fn find(&mut self, mut x: usize) -> usize {
        while ix(self.0[x]) != x {
            let p = ix(self.0[x]);
            self.0[x] = self.0[p];
            x = ix(self.0[x]);
        }
        x
    }

    /// Joins the sets of `a` and `b`; false if they already are one set.
    pub(super) fn union(&mut self, a: usize, b: usize) -> bool {
        let (ra, rb) = (self.find(a), self.find(b));
        if ra == rb {
            return false;
        }
        let (lo, hi) = (ra.min(rb), ra.max(rb));
        self.0[hi] = id32(lo);
        true
    }
}

/// A tree as adjacency lists, for the edge-overlap steps.
pub(super) struct Graph {
    pub nodes: Vec<P>,
    pub adj: Vec<Vec<u32>>,
}

/// The most neighbours of one node that the overlap search looks at (`proposed`, not measured).
const OVERLAP_POOL: usize = 64;

impl Graph {
    pub(super) fn from_raw(r: &Raw) -> Self {
        Self {
            nodes: r.nodes.clone(),
            adj: r.adjacency(),
        }
    }

    pub(super) fn into_raw(self) -> Raw {
        let mut edges = Vec::new();
        for (a, list) in self.adj.iter().enumerate() {
            for &b in list {
                if a < ix(b) {
                    edges.push((id32(a), b));
                }
            }
        }
        edges.sort_unstable();
        Raw {
            nodes: self.nodes,
            edges,
        }
    }

    fn unlink(&mut self, a: usize, b: usize) {
        self.adj[a].retain(|&w| ix(w) != b);
        self.adj[b].retain(|&w| ix(w) != a);
    }

    fn link(&mut self, a: usize, b: usize) {
        self.adj[a].push(id32(b));
        self.adj[b].push(id32(a));
    }

    /// Removes the overlap of the edges at `u`: while two neighbours `a` and `b` of `u` have a
    /// median point `m` of `u`, `a` and `b` that is not `u`, the edges `u-a` and `u-b` are
    /// replaced by `u-m`, `m-a` and `m-b`, which is shorter by the overlap of the two edges.
    /// This is our own formulation, not the algorithm of Ho, Vijayan and Wong (HVW), whose
    /// text was not read. PD18 section 5 (p13) and FLUTE08 section VI-B (preprint p8) only
    /// describe the idea in prose: remove the overlap of edges that share a node. The median
    /// point lies in the box of each pair of the three points, so the paths from `u` to `a`
    /// and `b` keep their length, the tree stays a tree, and its length falls by the gain, so
    /// the loop ends. `OVERLAP_POOL` (the nearest 64 neighbours of a node) is `proposed`.
    /// Returns the number of pair evaluations, as work.
    pub(super) fn steinerize_at(&mut self, u: usize) -> u64 {
        let mut work = 0_u64;
        loop {
            let pu = self.nodes[u];
            let mut pool: Vec<usize> = self.adj[u].iter().map(|&v| ix(v)).collect();
            if pool.len() < 2 {
                return work;
            }
            pool.sort_by_key(|&v| (dist(pu, self.nodes[v]), v));
            pool.truncate(OVERLAP_POOL);
            let mut best: Option<(i64, usize, usize, P)> = None;
            for (i, &a) in pool.iter().enumerate() {
                for &b in &pool[i + 1..] {
                    work += 1;
                    let (pa, pb) = (self.nodes[a], self.nodes[b]);
                    let m = P::virt(median3(pu.x, pa.x, pb.x), median3(pu.y, pa.y, pb.y));
                    let gain =
                        dist(pu, pa) + dist(pu, pb) - dist(pu, m) - dist(m, pa) - dist(m, pb);
                    if gain > best.map_or(0, |t| t.0) {
                        best = Some((gain, a, b, m));
                    }
                }
            }
            let Some((_, a, b, m)) = best else {
                return work;
            };
            self.unlink(u, a);
            self.unlink(u, b);
            if m.xy() == self.nodes[a].xy() {
                self.link(u, a);
                self.link(a, b);
            } else if m.xy() == self.nodes[b].xy() {
                self.link(u, b);
                self.link(b, a);
            } else {
                let mi = self.nodes.len();
                self.nodes.push(m);
                self.adj.push(Vec::new());
                self.link(u, mi);
                self.link(mi, a);
                self.link(mi, b);
            }
        }
    }
}

fn median3(a: i32, b: i32, c: i32) -> i32 {
    a.max(b).min(a.min(b).max(c))
}
