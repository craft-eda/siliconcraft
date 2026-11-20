//! The connections of a stored maze route and the parts of it that stay when only the
//! overflowed connections are ripped up.
//!
//! A route is a graph on the `GCell`s and layers: a wire run is a chain of unit edges between
//! neighbouring `GCell`s, a via is an edge between two layers of one `GCell`. A *connection* is
//! a maximal chain of edges between two *terminals*: a `GCell` that holds a pin of the net or a
//! node where three or more edges meet (a branch of the tree) or one ends. NTHU-Route 2.0 and
//! `FastRoute` rip up and reroute the two-pin connections of the Steiner tree that cross an
//! overflowed edge, not the whole net (Y.-J. Chang, Y.-T. Lee, J.-R. Gao, P.-C. Wu, T.-C.
//! Wang, "NTHU-Route 2.0: A Robust Global Router for Modern Designs", IEEE TCAD 29(12), 2010,
//! doi 10.1109/TCAD.2010.2061590, p. 1934); [`split`] finds the connections of a stored route
//! and keeps the others.
//!
//! The kept edges, less the branches that end in no pin, fall into *parts*: the groups of kept
//! `GCell`s and layers joined by kept edges. A part with no wire (the stack of vias of a pin
//! alone) or with no node in the `GCell` of a pin goes, and the pin is searched for again. Two
//! nodes in the `GCell` of one pin are not joined by the pin: its stack of vias reaches only the
//! lowest layer of the route there, so the parts stay apart until a search joins them.
//! [`crate::maze::route_net_kept`] joins the parts again, one search at a time, from the part
//! of pin 0 (the part with the lowest node in the `GCell` of pin 0, where its stack ends).
//!
//! Work and memory are linear in the size of the route; nothing here reads the demand but
//! through the closure `over`, so the result is a pure function of the route, the pins and the
//! closure.

use crate::grid::{GIdx, RouteGrid};
use crate::maze::GVia;
use crate::pattern::{GridRun, merge_runs};

/// What stays of a stored route when its overflowed connections are ripped up.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Kept {
    /// The wire runs that stay, merged.
    pub runs: Vec<GridRun>,
    /// The vias that stay, sorted.
    pub vias: Vec<GVia>,
    /// The nodes (column, row, layer) of the parts, part after part, each in the order of its
    /// layer, column and row.
    pub nodes: Vec<(GIdx, GIdx, u8)>,
    /// The end in `nodes` of each part, parts in the order of their first node.
    pub ends: Vec<u32>,
    /// The part that holds a node in the `GCell` of pin 0, if there is one.
    pub root: Option<u32>,
}

impl Kept {
    /// The parts.
    #[must_use]
    pub fn parts(&self) -> usize {
        self.ends.len()
    }

    /// The nodes of part `j`.
    #[must_use]
    pub fn part(&self, j: usize) -> &[(GIdx, GIdx, u8)] {
        let lo = if j == 0 { 0 } else { self.ends[j - 1] as usize };
        &self.nodes[lo..self.ends[j] as usize]
    }
}

/// A node as a sortable key: layer, column, row.
fn key(x: GIdx, y: GIdx, l: u8) -> u64 {
    (u64::from(l) << 32) | (u64::from(x) << 16) | u64::from(y)
}

fn unkey(k: u64) -> (GIdx, GIdx, u8) {
    (
        GIdx::try_from((k >> 16) & 0xffff).unwrap_or(0),
        GIdx::try_from(k & 0xffff).unwrap_or(0),
        u8::try_from(k >> 32).unwrap_or(0),
    )
}

/// One edge of the route graph: its two nodes, and whether it is a wire edge that `over` calls
/// overflowed, or a via (`layer` of the lower end, `u8::MAX` for a wire).
struct Edge {
    a: u32,
    b: u32,
    over: bool,
}

fn find(parent: &mut [u32], mut v: u32) -> u32 {
    while parent[v as usize] != v {
        let p = parent[v as usize];
        parent[v as usize] = parent[p as usize];
        v = parent[v as usize];
    }
    v
}

/// The parts of the route `runs`, `vias` of a net with pins in the `GCell`s `pins` (pin 0
/// first) that stay when every connection with an edge for which `over(layer, tile)` is true is
/// ripped up. `None` when nothing stays, or when no connection is overflowed.
///
/// The `tile` of a wire edge is that of the `GCell` further along its layer, the one that holds
/// the edge (`RouteGrid::walk`). A branch left with no pin at its end is ripped up too, and so
/// are the parts left with no pin or no wire.
#[must_use]
#[allow(
    clippy::too_many_lines,
    reason = "the graph, its connections, the pruning and the parts of one route in one place"
)]
pub fn split(
    grid: &RouteGrid,
    runs: &[GridRun],
    vias: &[GVia],
    pins: &[(GIdx, GIdx)],
    over: impl Fn(usize, usize) -> bool,
) -> Option<Kept> {
    let tiles = grid.tiles();
    // The nodes, sorted: the ends of every edge.
    let mut keys: Vec<u64> = Vec::new();
    for r in runs {
        let hz = grid.horizontal(usize::from(r.layer));
        for k in r.lo..=r.hi {
            keys.push(if hz {
                key(k, r.line, r.layer)
            } else {
                key(r.line, k, r.layer)
            });
        }
    }
    for v in vias {
        keys.push(key(v.x, v.y, v.layer));
        keys.push(key(v.x, v.y, v.layer + 1));
    }
    keys.sort_unstable();
    keys.dedup();
    let id = |k: u64| u32::try_from(keys.binary_search(&k).unwrap_or(0)).unwrap_or(0);
    let mut edges: Vec<Edge> = Vec::new();
    let mut any_over = false;
    for r in runs {
        let hz = grid.horizontal(usize::from(r.layer));
        let l = usize::from(r.layer);
        for k in r.lo..r.hi {
            let (ka, kb) = if hz {
                (key(k, r.line, r.layer), key(k + 1, r.line, r.layer))
            } else {
                (key(r.line, k, r.layer), key(r.line, k + 1, r.layer))
            };
            let (x, y) = if hz {
                (usize::from(k) + 1, usize::from(r.line))
            } else {
                (usize::from(r.line), usize::from(k) + 1)
            };
            let o = over(l, tiles.index(x, y));
            any_over |= o;
            edges.push(Edge {
                a: id(ka),
                b: id(kb),
                over: o,
            });
        }
    }
    if !any_over {
        return None;
    }
    let n_wire = edges.len();
    for v in vias {
        edges.push(Edge {
            a: id(key(v.x, v.y, v.layer)),
            b: id(key(v.x, v.y, v.layer + 1)),
            over: false,
        });
    }
    let nn = keys.len();
    // Adjacency in compressed form.
    let mut start = vec![0_u32; nn + 1];
    for e in &edges {
        start[e.a as usize + 1] += 1;
        start[e.b as usize + 1] += 1;
    }
    for i in 0..nn {
        start[i + 1] += start[i];
    }
    let mut fill = start.clone();
    let mut adj = vec![0_u32; edges.len() * 2];
    for (i, e) in edges.iter().enumerate() {
        for end in [e.a, e.b] {
            adj[fill[end as usize] as usize] = u32::try_from(i).unwrap_or(0);
            fill[end as usize] += 1;
        }
    }
    let deg = |v: usize| (start[v + 1] - start[v]) as usize;
    let mut cells: Vec<(GIdx, GIdx)> = pins.to_vec();
    cells.sort_unstable();
    cells.dedup();
    let pin_of = |x: GIdx, y: GIdx| cells.binary_search(&(x, y)).ok();
    let node_pin: Vec<Option<usize>> = keys
        .iter()
        .map(|&k| {
            let (x, y, _) = unkey(k);
            pin_of(x, y)
        })
        .collect();
    let terminal = |v: usize| node_pin[v].is_some() || deg(v) != 2;
    // The connections: chains of edges from a terminal to a terminal.
    let other = |e: u32, v: u32| {
        let ed = &edges[e as usize];
        if ed.a == v { ed.b } else { ed.a }
    };
    let mut seg_of = vec![u32::MAX; edges.len()];
    let mut seg_over: Vec<bool> = Vec::new();
    let mut chain: Vec<u32> = Vec::new();
    for v0 in 0..nn {
        if !terminal(v0) {
            continue;
        }
        for q in start[v0]..start[v0 + 1] {
            let e0 = adj[q as usize];
            if seg_of[e0 as usize] != u32::MAX {
                continue;
            }
            let s = u32::try_from(seg_over.len()).unwrap_or(0);
            chain.clear();
            let (mut e, mut v) = (e0, u32::try_from(v0).unwrap_or(0));
            loop {
                seg_of[e as usize] = s;
                chain.push(e);
                v = other(e, v);
                if terminal(v as usize) {
                    break;
                }
                // A node of degree 2: the other edge.
                let (p, q2) = (
                    adj[start[v as usize] as usize],
                    adj[start[v as usize] as usize + 1],
                );
                e = if p == e { q2 } else { p };
                if seg_of[e as usize] != u32::MAX {
                    break;
                }
            }
            seg_over.push(chain.iter().any(|&c| edges[c as usize].over));
        }
    }
    let mut keep: Vec<bool> = (0..edges.len())
        .map(|i| {
            if seg_of[i] == u32::MAX {
                // A loop of nodes of degree 2 with no terminal: edge by edge.
                !edges[i].over
            } else {
                !seg_over[seg_of[i] as usize]
            }
        })
        .collect();
    // The kept degree; branches that end in no pin go.
    let mut kdeg = vec![0_u32; nn];
    for (i, e) in edges.iter().enumerate() {
        if keep[i] {
            kdeg[e.a as usize] += 1;
            kdeg[e.b as usize] += 1;
        }
    }
    let mut stack: Vec<u32> = (0..nn)
        .filter(|&v| kdeg[v] == 1 && node_pin[v].is_none())
        .map(|v| u32::try_from(v).unwrap_or(0))
        .collect();
    while let Some(v) = stack.pop() {
        if kdeg[v as usize] != 1 {
            continue;
        }
        let e = (start[v as usize]..start[v as usize + 1])
            .map(|q| adj[q as usize])
            .find(|&e| keep[e as usize]);
        let Some(e) = e else { continue };
        keep[e as usize] = false;
        kdeg[v as usize] = 0;
        let w = other(e, v);
        kdeg[w as usize] -= 1;
        if kdeg[w as usize] == 1 && node_pin[w as usize].is_none() {
            stack.push(w);
        }
    }
    // The parts: kept edges join their ends and nothing else does. A part with no wire (the
    // stack of vias of a pin alone) or with no pin goes; the pin then is searched for.
    let mut parent: Vec<u32> = (0..u32::try_from(nn).unwrap_or(0)).collect();
    for (i, e) in edges.iter().enumerate() {
        if keep[i] {
            let (ra, rb) = (find(&mut parent, e.a), find(&mut parent, e.b));
            if ra != rb {
                parent[ra.max(rb) as usize] = ra.min(rb);
            }
        }
    }
    let mut has_wire = vec![false; nn];
    let mut has_pin = vec![false; nn];
    for (i, e) in edges.iter().enumerate() {
        if keep[i] {
            let r = find(&mut parent, e.a) as usize;
            has_wire[r] |= i < n_wire;
            has_pin[r] |= node_pin[e.a as usize].is_some() || node_pin[e.b as usize].is_some();
        }
    }
    for (i, e) in edges.iter().enumerate() {
        if keep[i] {
            let r = find(&mut parent, e.a) as usize;
            keep[i] = has_wire[r] && has_pin[r];
        }
    }
    let mut out = Kept::default();
    for (i, e) in edges.iter().enumerate() {
        if !keep[i] {
            continue;
        }
        if i < n_wire {
            let (x, y, l) = unkey(keys[e.a as usize]);
            let (x2, y2, _) = unkey(keys[e.b as usize]);
            let hz = grid.horizontal(usize::from(l));
            out.runs.push(if hz {
                GridRun {
                    layer: l,
                    line: y,
                    lo: x.min(x2),
                    hi: x.max(x2),
                }
            } else {
                GridRun {
                    layer: l,
                    line: x,
                    lo: y.min(y2),
                    hi: y.max(y2),
                }
            });
        } else {
            let (x, y, l) = unkey(keys[e.a as usize]);
            out.vias.push(GVia { layer: l, x, y });
        }
    }
    if out.runs.is_empty() {
        return None;
    }
    merge_runs(&mut out.runs);
    out.vias.sort_unstable();
    out.vias.dedup();
    // The nodes of each part, parts in the order of their first node.
    let mut live = vec![false; nn];
    for (i, e) in edges.iter().enumerate() {
        if keep[i] {
            live[e.a as usize] = true;
            live[e.b as usize] = true;
        }
    }
    let mut member: Vec<(u32, u32)> = Vec::new();
    for (v, &on) in live.iter().enumerate() {
        if on {
            let v = u32::try_from(v).unwrap_or(0);
            member.push((find(&mut parent, v), v));
        }
    }
    let mut first: Vec<(u32, u32)> = Vec::new();
    for &(r, v) in &member {
        if !first.iter().any(|&(rr, _)| rr == r) {
            first.push((r, v));
        }
    }
    first.sort_by_key(|&(_, v)| v);
    // The part of pin 0 is the one with the lowest node in its `GCell`: the stack of the pin
    // ends there.
    let root_pin = pins.first().and_then(|&(x, y)| pin_of(x, y));
    let root_part = root_pin.and_then(|p| {
        member
            .iter()
            .find(|&&(_, v)| node_pin[v as usize] == Some(p))
            .map(|&(r, _)| r)
    });
    for (j, &(r, _)) in first.iter().enumerate() {
        for &(rr, v) in &member {
            if rr == r {
                out.nodes.push(unkey(keys[v as usize]));
            }
        }
        out.ends
            .push(u32::try_from(out.nodes.len()).unwrap_or(u32::MAX));
        if Some(r) == root_part {
            out.root = Some(u32::try_from(j).unwrap_or(0));
        }
    }
    Some(out)
}
