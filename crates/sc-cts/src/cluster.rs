//! Leaf clusters by recursive geometric bisection.
//!
//! The sinks of a tree are split at the median of the longer side of their bounding box (ties
//! by sink index) until each part has at most `cluster_size` sinks, a rectilinear diameter of
//! at most `cluster_diameter_dbu`, and a zero-skew subtree that the strongest cell drives
//! within the limits. Each such part is one cluster: its subtree, built by greedy DME without
//! buffers, gets the weakest cell that drives it within the limits at its root. A part that
//! breaks the electrical check after its subtree is built is split again (re-cluster repair).
//! A single sink is always a cluster. Basis: clustering-based zero-skew routing
//! \[@edahiro93\] and sink pre-clustering \[@han20\]; bisection needs no seed and gives
//! balanced clusters. `groups` cuts the same way by distance and count only: the groups of a
//! level of the level builder that gathers its nodes with repeaters.
//!
//! The parts of one wave are worked in parallel and kept in bisection order, so the clusters
//! (and the IDs of their nodes) are the same at any thread count. Each part sizes its arrays by
//! its own sinks; the peak is the threads times the largest part.

use craft_api::diag::Diagnostic;
use craft_core::geom::Point;

use crate::build::Sink;
use crate::dme::{Cx, NONE, Node, greedy};
use crate::geom::Trr;
use crate::model::pick_cell;

/// A finished cluster: its nodes (local IDs, children before parents), its root, and whether
/// the cell at the root drives it within the limits.
pub struct Cluster {
    /// The nodes; the IDs in `kids` are local.
    pub nodes: Vec<Node>,
    /// The local ID of the root, which carries the cell.
    pub root: u32,
    /// The cell drives the cluster within the limits.
    pub fits: bool,
}

enum Part {
    Todo(Vec<u32>),
    Done(Cluster),
}

/// The rectilinear diameter of the bounding box of the sinks of `part`.
fn diameter(sinks: &[Sink], part: &[u32]) -> i64 {
    let (mut x0, mut x1, mut y0, mut y1) = (i64::MAX, i64::MIN, i64::MAX, i64::MIN);
    for &s in part {
        let p = sinks[s as usize].at;
        x0 = x0.min(i64::from(p.x));
        x1 = x1.max(i64::from(p.x));
        y0 = y0.min(i64::from(p.y));
        y1 = y1.max(i64::from(p.y));
    }
    (x1 - x0) + (y1 - y0)
}

/// The two halves of `part` at the median of the longer side of its bounding box.
fn halves(sinks: &[Sink], mut part: Vec<u32>) -> (Vec<u32>, Vec<u32>) {
    let at = |s: u32| sinks[s as usize].at;
    let (mut x0, mut x1, mut y0, mut y1) = (i32::MAX, i32::MIN, i32::MAX, i32::MIN);
    for &s in &part {
        let p = at(s);
        x0 = x0.min(p.x);
        x1 = x1.max(p.x);
        y0 = y0.min(p.y);
        y1 = y1.max(p.y);
    }
    let by_x = i64::from(x1) - i64::from(x0) >= i64::from(y1) - i64::from(y0);
    let key = |s: u32| {
        let p: Point = at(s);
        (if by_x { p.x } else { p.y }, s)
    };
    part.sort_unstable_by_key(|&s| key(s));
    let right = part.split_off(part.len() / 2);
    (part, right)
}

/// The cluster of `part`, or `None` when it must be split.
fn try_cluster(sinks: &[Sink], part: &[u32], cx: &Cx<'_>) -> Result<Option<Cluster>, Diagnostic> {
    let single = part.len() == 1;
    if !single
        && (part.len() > cx.lim.cluster_size || diameter(sinks, part) > cx.lim.cluster_diameter_dbu)
    {
        return Ok(None);
    }
    let mut nodes: Vec<Node> = part
        .iter()
        .map(|&s| {
            let k = &sinks[s as usize];
            Node::leaf(s, Trr::point(k.at), k.cap_ff, k.offset_ps)
        })
        .collect();
    let leaves: Vec<u32> = (0..u32::try_from(part.len()).unwrap_or(NONE)).collect();
    let mut over = 0;
    let root = greedy(&mut nodes, leaves, cx, false, &mut over)?;
    // A model that knows the built wire gives the load of the cluster's stage: its pins and the
    // Steiner tree of them from the point of the buffer.
    let pts: Vec<Point> = part.iter().map(|&s| sinks[s as usize].at).collect();
    let at = nodes[root as usize].arc.nearest(part_centroid(sinks, part));
    if let Some(len) = cx.model.stage_wire(at, &pts) {
        let pins: f64 = part.iter().map(|&s| sinks[s as usize].cap_ff).sum();
        nodes[root as usize].below.cap = pins + cx.model.wire().cap(len);
    }
    let top = nodes[root as usize];
    if !single && !cx.strong_fits(top.below.cap, top.w) {
        return Ok(None);
    }
    let (cell, fits) = pick_cell(cx.model, cx.lim, top.below.cap, top.w);
    nodes[root as usize].cell = u16::try_from(cell).unwrap_or(u16::MAX);
    Ok(Some(Cluster { nodes, root, fits }))
}

/// The clusters of the sinks `part` (indices into `sinks`), in bisection order.
///
/// # Errors
/// What the merges report: `CTS0101`, `KRN0002`, `KRN0003`.
pub fn clusters(sinks: &[Sink], part: Vec<u32>, cx: &Cx<'_>) -> Result<Vec<Cluster>, Diagnostic> {
    if part.is_empty() {
        return Ok(Vec::new());
    }
    let mut parts = vec![Part::Todo(part)];
    loop {
        let todo: Vec<(usize, &Vec<u32>)> = parts
            .iter()
            .enumerate()
            .filter_map(|(k, p)| match p {
                Part::Todo(v) => Some((k, v)),
                Part::Done(_) => None,
            })
            .collect();
        if todo.is_empty() {
            break;
        }
        let made = craft_kernel::try_map(&todo, |_, &(_, v)| try_cluster(sinks, v, cx))?;
        let mut next = Vec::with_capacity(parts.len() + todo.len());
        let mut made = made.into_iter();
        for p in parts {
            match p {
                Part::Done(c) => next.push(Part::Done(c)),
                Part::Todo(v) => {
                    if let Some(c) = made.next().flatten() {
                        next.push(Part::Done(c));
                    } else {
                        let (l, r) = halves(sinks, v);
                        next.push(Part::Todo(l));
                        next.push(Part::Todo(r));
                    }
                }
            }
        }
        parts = next;
    }
    Ok(parts
        .into_iter()
        .filter_map(|p| match p {
            Part::Done(c) => Some(c),
            Part::Todo(_) => None,
        })
        .collect())
}

/// The centroid of the sinks of `part`, rounded down.
pub(crate) fn part_centroid(sinks: &[Sink], part: &[u32]) -> Point {
    let (mut x, mut y) = (0i64, 0i64);
    for &s in part {
        x += i64::from(sinks[s as usize].at.x);
        y += i64::from(sinks[s as usize].at.y);
    }
    let n = i64::try_from(part.len().max(1)).unwrap_or(1);
    Point {
        x: i32::try_from(x.div_euclid(n)).unwrap_or(0),
        y: i32::try_from(y.div_euclid(n)).unwrap_or(0),
    }
}

/// Groups of the sinks `part` by the same bisection as [`clusters`], each with at most `most`
/// sinks, all within `reach` (rectilinear) of the centroid of the group, in bisection order.
/// A single sink is always a group. The parts of one wave are checked in parallel.
///
/// # Errors
/// What the kernel map reports; the check itself raises nothing.
pub(crate) fn groups(
    sinks: &[Sink],
    part: Vec<u32>,
    reach: i64,
    most: usize,
) -> Result<Vec<Vec<u32>>, Diagnostic> {
    let fits = |p: &[u32]| {
        if p.len() <= 1 {
            return true;
        }
        if p.len() > most {
            return false;
        }
        let c = part_centroid(sinks, p);
        p.iter()
            .all(|&s| craft_core::geom::manhattan(sinks[s as usize].at, c) <= reach)
    };
    let mut done: Vec<(bool, Vec<u32>)> = vec![(false, part)];
    while done.iter().any(|(ok, _)| !ok) {
        let checked = craft_kernel::try_map(&done, |_, (ok, p)| Ok(*ok || fits(p)))?;
        let mut next = Vec::with_capacity(done.len() * 2);
        for ((_, p), ok) in done.into_iter().zip(checked) {
            if ok {
                next.push((true, p));
            } else {
                let (l, r) = halves(sinks, p);
                next.push((false, l));
                next.push((false, r));
            }
        }
        done = next;
    }
    Ok(done.into_iter().map(|(_, p)| p).collect())
}
