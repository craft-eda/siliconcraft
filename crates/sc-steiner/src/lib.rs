//! Steiner trees of nets: FLUTE for nets up to `pd_degree` pins, Prim-Dijkstra above
//! ([`SteinerKnobs::min_length`]: FLUTE at every degree). Shared by
//! the timer and routing.
//!
//! - `flute`: FLUTE08, a lookup-table rectilinear Steiner minimal tree, exact up to degree 9
//!   and net breaking above (Chu and Wong, IEEE TCAD 27(1), 2008).
//! - `lut`: the FLUTE tables `POWV9.dat` and `POST9.dat`, embedded at build time.
//! - `pd`: PD18, the Prim-Dijkstra spanning tree made a Steiner tree (Alpert et al., ISPD
//!   2018), grown on the rectilinear spanning graph of ZSN02 (Zhou, Shenoy and Nicholls, IPL
//!   81(5), 2002) in `O(n log n)`.
//! - `bi1s`: the Batched Iterated 1-Steiner oracle of KR92, for tests only.
//!
//! The tree depends on the pins and not on their input order: pins are sorted by
//! `(x, y, pin ID)` before the build, and the driver is the first pin of the input.

pub mod codes;
pub mod flute;
pub mod lut;
mod pd;
mod raw;

#[cfg(test)]
pub mod bi1s;
#[cfg(test)]
mod measure;
#[cfg(test)]
mod tests;

pub use codes::CODES;
pub use lut::Lut;

use sc_core::geom::Point;

use flute::Ctx;
use raw::{BRIDGE, P, Raw, VIRT, id32};

/// A routing tree of one net.
///
/// `nodes` holds the pins first, in input order, then the Steiner points. `edges` are
/// `(parent, child)` pairs of node indices, rooted at node 0, the driver, in depth-first
/// preorder: an edge is listed when its child is first reached, and the children of a node
/// are visited in order of `(x, y)`, pins before Steiner points, then pin ID.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tree {
    /// The pins in input order, then the Steiner points.
    pub nodes: Vec<Point>,
    /// `(parent, child)` in depth-first preorder.
    pub edges: Vec<(u32, u32)>,
}

impl Tree {
    /// The total Manhattan length of the edges.
    #[must_use]
    pub fn length(&self) -> i64 {
        self.edges
            .iter()
            .map(|&(a, b)| {
                let (p, q) = (self.nodes[a as usize], self.nodes[b as usize]);
                (i64::from(p.x) - i64::from(q.x)).abs() + (i64::from(p.y) - i64::from(q.y)).abs()
            })
            .sum()
    }
}

/// The parameters of the tree builder.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SteinerKnobs {
    /// Nets with more pins than this get a Prim-Dijkstra tree (`pd_degree` of the caller).
    pub pd_degree: usize,
    /// The Prim-Dijkstra weight of the path length (`pd_alpha` of the caller).
    pub pd_alpha: f64,
    /// The FLUTE accuracy `A`, the number of ways of breaking a net that are tried.
    pub accuracy: usize,
    /// The reciprocal of the breaking range `delta` of FLUTE08 section VI-B.
    pub delta_den: usize,
}

impl SteinerKnobs {
    /// The parameters for a degree limit and a Prim-Dijkstra weight. The accuracy and the
    /// breaking range are the defaults of FLUTE08.
    #[must_use]
    pub fn new(pd_degree: usize, pd_alpha: f64) -> Self {
        Self {
            pd_degree,
            pd_alpha,
            accuracy: flute::DEFAULT_ACCURACY,
            delta_den: flute::DEFAULT_DELTA_DEN,
        }
    }

    /// The parameters of a minimum-length tree at every degree: FLUTE for every net, with the
    /// net breaking of FLUTE08 above degree 9, and no Prim-Dijkstra tree. The weight is never
    /// read; it is 0 so that two such values are equal.
    #[must_use]
    pub fn min_length() -> Self {
        Self::new(usize::MAX, 0.0)
    }
}

/// The tree of a net. `pins[0]` is the driver; the others are sinks. Pin IDs must differ.
#[must_use]
pub fn steiner(pins: &[(Point, u32)], knobs: &SteinerKnobs, lut: &Lut) -> Tree {
    steiner_counted(pins, knobs, lut).0
}

/// [`steiner`] and the work it took, in operations of the build (sorting steps, table
/// solutions evaluated, nodes scanned, edge pairs compared). The count depends on the pins
/// only.
#[must_use]
pub fn steiner_counted(pins: &[(Point, u32)], knobs: &SteinerKnobs, lut: &Lut) -> (Tree, u64) {
    steiner_with(pins, knobs, lut, pd::tree)
}

/// The Prim-Dijkstra builder of [`steiner_with`]: points in canonical order, pin IDs, the root,
/// `alpha` and the context.
type PdBuilder = fn(&[P], &[u32], usize, f64, &mut Ctx<'_>) -> Raw;

/// [`steiner_counted`] with the Prim-Dijkstra builder `pd`: `pd::tree`, or in the tests the
/// all-pairs reference `pd::tree_dense`.
fn steiner_with(
    pins: &[(Point, u32)],
    knobs: &SteinerKnobs,
    lut: &Lut,
    pd: PdBuilder,
) -> (Tree, u64) {
    let n = pins.len();
    if n == 0 {
        return (
            Tree {
                nodes: Vec::new(),
                edges: Vec::new(),
            },
            0,
        );
    }
    // Canonical order: by (x, y, pin ID), then by input position so equal IDs cannot loop.
    let mut canon: Vec<usize> = (0..n).collect();
    canon.sort_by_key(|&i| (pins[i].0.x, pins[i].0.y, pins[i].1, i));
    let pts: Vec<P> = canon
        .iter()
        .enumerate()
        .map(|(c, &i)| P {
            x: pins[i].0.x,
            y: pins[i].0.y,
            id: id32(c),
        })
        .collect();
    let driver = canon.iter().position(|&i| i == 0).unwrap_or(0);
    let mut ctx = Ctx {
        lut,
        delta_den: knobs.delta_den,
        work: 0,
    };
    let mut raw = if n > knobs.pd_degree {
        let uid: Vec<u32> = canon.iter().map(|&i| pins[i].1).collect();
        pd(&pts, &uid, driver, knobs.pd_alpha, &mut ctx)
    } else {
        flute::solve(&pts, knobs.accuracy, &mut ctx)
    };
    // A bridge point that nothing needs any more is a Steiner point.
    for p in &mut raw.nodes {
        if p.id == BRIDGE {
            p.id = VIRT;
        }
    }
    raw.coalesce();
    raw.prune();
    let tree = root(&raw, pins, &canon, driver);
    (tree, ctx.work)
}

/// Roots `raw` at the driver and numbers the nodes as [`Tree`] states.
fn root(raw: &Raw, pins: &[(Point, u32)], canon: &[usize], driver: usize) -> Tree {
    let n = pins.len();
    let mut nodes: Vec<Point> = pins.iter().map(|p| p.0).collect();
    let mut adj = raw.adjacency();
    let order_key = |i: usize| {
        let p = raw.nodes[i];
        (p.x, p.y, p.id == VIRT, p.id)
    };
    for list in &mut adj {
        list.sort_by_key(|&i| order_key(i as usize));
    }
    // Output index of each raw node: pins by input position, Steiner points as reached.
    let mut out = vec![u32::MAX; raw.nodes.len()];
    for (i, p) in raw.nodes.iter().enumerate() {
        if p.id != VIRT {
            out[i] = id32(canon[p.id as usize]);
        }
    }
    let Some(start) = raw
        .nodes
        .iter()
        .position(|p| p.id != VIRT && p.id as usize == driver)
    else {
        return Tree {
            nodes,
            edges: Vec::new(),
        };
    };
    let mut edges = Vec::with_capacity(raw.nodes.len());
    let mut seen = vec![false; raw.nodes.len()];
    // (node, parent) with children pushed in reverse so the first child is visited first.
    let mut stack = vec![(start, usize::MAX)];
    while let Some((v, parent)) = stack.pop() {
        if seen[v] {
            continue;
        }
        seen[v] = true;
        if raw.nodes[v].id == VIRT {
            out[v] = id32(nodes.len());
            nodes.push(Point {
                x: raw.nodes[v].x,
                y: raw.nodes[v].y,
            });
        }
        if parent != usize::MAX {
            edges.push((out[parent], out[v]));
        }
        for &w in adj[v].iter().rev() {
            if !seen[w as usize] {
                stack.push((w as usize, v));
            }
        }
    }
    debug_assert!(nodes.len() >= n);
    Tree { nodes, edges }
}
