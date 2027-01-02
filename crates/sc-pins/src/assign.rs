//! Automatic I/O pin placement: each port without a fixed pin gets one free slot, chosen by the
//! cost of its net with the pin in that slot.
//!
//! The cost of a slot for a port is the half-perimeter of the box of an [`Anchor`] and the slot
//! point (doubled DBU, so a pin on a half unit is exact). With the anchor the box of the other
//! pins of the port's net at their current places, it is the net's HPWL with the pin in that
//! slot, the cost of the reference pin placer (Bandeira et al., NEWCAS 2020); the caller may give
//! another anchor (a point, or the box of other pins).
//!
//! The order of the work, after the reference:
//!
//! 1. Groups, in rule order: each takes the run of consecutive free slots of one edge, one per
//!    member, with the lowest summed cost; an ordered group in list order along the slot index
//!    (the order the check wants), any other in the order of the members' targets along that
//!    edge. A run has no pin between its ends.
//! 2. Mirrored pairs, in rule order: the pair of free slots across the boundary from each other
//!    with the lowest summed cost; a pair with one pin already placed (fixed, or by its group)
//!    takes the slot across from it.
//! 3. The other ports, by [`Method`]:
//!    - [`Method::Assign`]: the free slots of each edge are cut into sections of at most
//!      `section_slots` consecutive slots; each port, in port order, goes to the section with
//!      the lowest cost that still has room for it (the greedy section step of the reference):
//!      room is a matching of the section's ports to slots that each may use, grown by an
//!      augmenting path (Kuhn 1955), so the slots outside a port's region or layers are no room
//!      for it; when no section has room, an augmenting path over all sections moves ports
//!      between sections, so the step fails only when no assignment exists; then
//!      each section solves the assignment of its ports to its slots exactly, by the Hungarian
//!      method (Kuhn 1955, Munkres 1957; `pathfinding::kuhn_munkres_min`). The sections are
//!      independent and run in parallel. The point of the sections is the cost: `O(n^3)` per
//!      section instead of over all ports (Bandeira et al.). The cost of a port in a section is
//!      that of its cheapest slot there (the slots next to the anchor's centre, as the cost is
//!      convex along an edge), not that of the middle slot as in the reference: our change,
//!      measured on the design page (a port near a section end no longer goes to the wrong
//!      section).
//!    - [`Method::Nearest`]: each port, in port order, takes the free slot with the lowest
//!      cost, that is the slot nearest to its anchor. The baseline of the exact assignment.
//!
//! A port may use a slot that [`Bound::allows`] (excluded intervals, edge intervals, layer rules)
//! and that is within the move limit of the port, if it has one. Fixed pins keep their slots:
//! the caller passes the free slots of [`Bound::free_slots`].
//!
//! Serial parts: the groups and pairs are placed one after the other (each search over the
//! slots is parallel); the section step is in port order over the sections of each port (ports
//! times sections, with the costs computed in parallel before it; an augmenting path inside a
//! section costs that section, one over all sections only when no section has room); the nearest method is in port
//! order with a search of `O(log slots)` per port. Every result is a function of the input
//! alone, at any thread count.

use std::collections::BTreeSet;

use craft_api::diag::Diagnostic;
use craft_core::geom::Point;
use pathfinding::kuhn_munkres::kuhn_munkres_min;
use pathfinding::matrix::Matrix;
use rayon::prelude::*;

use crate::codes;
use crate::ports::{Bound, PinAt, edge_name, opposite};
use crate::rules::PinRules;
use crate::slots::{Edge, Slot, SlotGrid, along, edge_of};

/// The box a port's pin is pulled towards, in doubled DBU: the box of the other pins of its
/// net, or a point (`lo == hi`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Anchor {
    /// The lower corner (x, y), doubled.
    pub lo: [i64; 2],
    /// The upper corner (x, y), doubled.
    pub hi: [i64; 2],
}

impl Anchor {
    /// The anchor of one point given in doubled DBU.
    #[must_use]
    pub fn point(x2: i64, y2: i64) -> Anchor {
        Anchor {
            lo: [x2, y2],
            hi: [x2, y2],
        }
    }

    /// The half-perimeter of the box of the anchor and `at`, in doubled DBU.
    #[must_use]
    pub fn cost(&self, at: Point) -> i64 {
        let p = [2 * i64::from(at.x), 2 * i64::from(at.y)];
        (0..2)
            .map(|d| self.hi[d].max(p[d]) - self.lo[d].min(p[d]))
            .sum()
    }

    /// The centre of the box along `edge`, doubled.
    fn centre_along(&self, edge: Edge) -> i64 {
        let d = usize::from(!edge.along_x());
        (self.lo[d] + self.hi[d]).div_euclid(2)
    }
}

/// A limit on the move of a pin: the slot must be within `max` DBU (Manhattan) of `at`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limit {
    /// The point the pin moves from.
    pub at: Point,
    /// The largest move in DBU, 0 or more.
    pub max: i64,
}

/// A port to place.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Want {
    /// The port index in the list given to [`crate::bind`].
    pub port: usize,
    /// The anchor of its cost.
    pub anchor: Anchor,
    /// Its move limit, if any.
    pub limit: Option<Limit>,
}

/// How the ports that are in no group or pair get their slots.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Method {
    /// Sections and an exact assignment per section.
    Assign,
    /// Each port in port order takes the free slot with the lowest cost.
    Nearest,
}

/// The settings of [`assign`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Settings {
    /// The method of the single ports.
    pub method: Method,
    /// The largest number of slots of a section, above 0.
    pub section_slots: usize,
}

/// The slot of one port.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Assigned {
    /// The port index.
    pub port: usize,
    /// The slot.
    pub slot: Slot,
    /// The cost of the slot for the port, doubled DBU.
    pub cost: i64,
}

/// The result of [`assign`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Outcome {
    /// One slot per port to place, in port order.
    pub pins: Vec<Assigned>,
    /// The sections of the assignment (0 for the nearest method).
    pub sections: usize,
}

/// A cost above every real sum of a section: an unusable slot.
const BIG: i64 = 1 << 52;

/// The free slots and what holds them.
struct Work<'a> {
    bound: &'a Bound,
    grid: &'a SlotGrid,
    names: &'a [String],
    wants: &'a [Want],
    /// The free slots, in index order.
    slots: Vec<Slot>,
    /// The free-slot range of each edge.
    edges: [std::ops::Range<usize>; 4],
    /// Whether each free slot is taken.
    used: Vec<bool>,
    /// The free slot of each want, once placed.
    placed: Vec<Option<usize>>,
    /// The want of each port, by port index.
    want_of: Vec<Option<usize>>,
    /// The positions along each edge of the fixed pins, sorted.
    fixed_along: [Vec<i64>; 4],
    /// The fixed pin of each port, by port index.
    fixed_of: Vec<Option<Point>>,
}

impl Work<'_> {
    fn allows(&self, w: usize, k: usize) -> bool {
        let want = &self.wants[w];
        let s = &self.slots[k];
        self.bound.allows(want.port, s)
            && want.limit.is_none_or(|l| {
                (i64::from(s.at.x) - i64::from(l.at.x)).abs()
                    + (i64::from(s.at.y) - i64::from(l.at.y)).abs()
                    <= l.max
            })
    }

    fn cost(&self, w: usize, k: usize) -> i64 {
        self.wants[w].anchor.cost(self.slots[k].at)
    }

    fn take(&mut self, w: usize, k: usize) {
        self.used[k] = true;
        self.placed[w] = Some(k);
    }

    /// Whether a fixed pin of `edge` lies strictly between the positions `a` and `b`.
    fn fixed_between(&self, edge: Edge, a: i64, b: i64) -> bool {
        let (lo, hi) = (a.min(b), a.max(b));
        let v = &self.fixed_along[edge as usize];
        let i = v.partition_point(|&x| x <= lo);
        v.get(i).is_some_and(|&x| x < hi)
    }

    /// The lowest cost of want `w` over the slots `section` (consecutive free slots of one
    /// edge): the cost along an edge is convex, so the slots next to the anchor's centre on
    /// each side hold it.
    fn best_in(&self, w: usize, section: &[usize]) -> i64 {
        let edge = self.slots[section[0]].edge;
        let target = rank(edge, self.wants[w].anchor.centre_along(edge) / 2);
        let i = section.partition_point(|&k| rank(edge, SlotGrid::along(&self.slots[k])) < target);
        [i.checked_sub(1), Some(i)]
            .into_iter()
            .flatten()
            .filter_map(|j| section.get(j))
            .map(|&k| self.cost(w, k))
            .min()
            .unwrap_or(i64::MAX)
    }

    /// The run of `k` free slots of `edge` from free slot `j`: the next slots in index order, at
    /// `k` positions that each follow the last (a slot at the position of the slot taken before
    /// it is passed over, so an ordered group is in strict order along the edge). `None` when
    /// the edge ends first or a slot at a new position is taken.
    fn run(&self, edge: Edge, j: usize, k: usize) -> Option<Vec<usize>> {
        let mut run = Vec::with_capacity(k);
        let mut last = None;
        for i in j..self.edges[edge as usize].end {
            let pos = SlotGrid::along(&self.slots[i]);
            if last == Some(pos) {
                continue;
            }
            if self.used[i] {
                return None;
            }
            run.push(i);
            last = Some(pos);
            if run.len() == k {
                return Some(run);
            }
        }
        None
    }

    /// The point of the pin of `port` placed so far: fixed, or placed by this run.
    fn point_of(&self, port: usize) -> Option<Point> {
        if let Some(p) = self.fixed_of.get(port).copied().flatten() {
            return Some(p);
        }
        let w = self.want_of.get(port).copied().flatten()?;
        self.placed[w].map(|k| self.slots[k].at)
    }
}

/// Assigns a free slot to every port of `wants` (see the module doc). `free` are the free slots
/// of `grid` (from [`Bound::free_slots`] with the fixed pins `fixed`), in index order; `names`
/// are the port names for the messages, by port index. The result has one slot per want, in
/// port order.
///
/// # Errors
/// `PIN0004` when there are more ports than free slots; `PIN0038` when a group, a pair or a
/// port has no slot it may use left.
#[allow(clippy::too_many_arguments, reason = "the inputs of one assignment")]
pub fn assign(
    geo: &PinRules,
    grid: &SlotGrid,
    bound: &Bound,
    names: &[String],
    fixed: &[PinAt],
    free: &[u64],
    wants: &[Want],
    settings: &Settings,
) -> Result<Outcome, Diagnostic> {
    if wants.len() > free.len() {
        return Err(geo.short(grid, wants.len(), Some(free.len())));
    }
    let slots: Vec<Slot> = free.iter().filter_map(|&i| grid.get(i)).collect();
    let mut edges = [0..0, 0..0, 0..0, 0..0];
    let mut start = 0;
    for e in Edge::ALL {
        let n = slots[start..].partition_point(|s| s.edge == e);
        edges[e as usize] = start..start + n;
        start += n;
    }
    let ports = bound.port_rules.len();
    let mut want_of = vec![None; ports];
    for (w, want) in wants.iter().enumerate() {
        if let Some(x) = want_of.get_mut(want.port) {
            *x = Some(w);
        }
    }
    let mut fixed_along: [Vec<i64>; 4] = Default::default();
    let mut fixed_of = vec![None; ports];
    for p in fixed {
        if let Some(e) = edge_of(bound.boundary, p.at) {
            fixed_along[e as usize].push(along(e, p.at));
        }
        if let Some(x) = fixed_of.get_mut(p.port) {
            *x = Some(p.at);
        }
    }
    for v in &mut fixed_along {
        v.sort_unstable();
    }
    let mut work = Work {
        bound,
        grid,
        names,
        wants,
        used: vec![false; slots.len()],
        slots,
        edges,
        placed: vec![None; wants.len()],
        want_of,
        fixed_along,
        fixed_of,
    };
    place_groups(&mut work)?;
    place_mirrors(&mut work)?;
    let singles: Vec<usize> = (0..wants.len())
        .filter(|&w| work.placed[w].is_none())
        .collect();
    let sections = match settings.method {
        Method::Nearest => {
            place_nearest(&mut work, &singles)?;
            0
        }
        Method::Assign => place_sections(&mut work, &singles, settings.section_slots.max(1))?,
    };
    let mut pins: Vec<Assigned> = (0..wants.len())
        .filter_map(|w| {
            work.placed[w].map(|k| Assigned {
                port: wants[w].port,
                slot: work.slots[k],
                cost: work.cost(w, k),
            })
        })
        .collect();
    pins.sort_by_key(|a| a.port);
    Ok(Outcome { pins, sections })
}

fn no_slot(what: String) -> Diagnostic {
    Diagnostic::new(codes::NO_SLOT, what)
}

/// The rank of a position along `edge` in slot index order.
fn rank(edge: Edge, pos: i64) -> i64 {
    if matches!(edge, Edge::Bottom | Edge::Right) {
        pos
    } else {
        -pos
    }
}

fn place_groups(work: &mut Work<'_>) -> Result<(), Diagnostic> {
    for g in &work.bound.groups {
        let members: Vec<usize> = g
            .ports
            .iter()
            .filter_map(|&p| work.want_of.get(p).copied().flatten())
            .filter(|&w| work.placed[w].is_none())
            .collect();
        if members.is_empty() {
            continue;
        }
        let k = members.len();
        // The members in the order they take the run, per edge.
        let orders: Vec<Vec<usize>> = Edge::ALL
            .iter()
            .map(|&e| {
                let mut m = members.clone();
                if !g.ordered {
                    m.sort_by_key(|&w| {
                        (
                            rank(e, work.wants[w].anchor.centre_along(e)),
                            work.wants[w].port,
                        )
                    });
                }
                m
            })
            .collect();
        let starts: Vec<(Edge, usize)> = Edge::ALL
            .iter()
            .flat_map(|&e| work.edges[e as usize].clone().map(move |j| (e, j)))
            .collect();
        let w = &*work;
        let best = starts
            .par_iter()
            .filter_map(|&(e, j)| {
                let run = w.run(e, j, k)?;
                let (a, b) = (
                    SlotGrid::along(&w.slots[run[0]]),
                    SlotGrid::along(&w.slots[run[k - 1]]),
                );
                if w.fixed_between(e, a, b) {
                    return None;
                }
                let order = &orders[e as usize];
                let mut sum = 0;
                for (&m, &slot) in order.iter().zip(&run) {
                    if !w.allows(m, slot) {
                        return None;
                    }
                    sum += w.cost(m, slot);
                }
                Some((sum, j, e))
            })
            .min();
        let Some((_, j, e)) = best else {
            return Err(no_slot(format!(
                "group {} has {k} ports to place and no run of {k} free slots on one edge without a pin between its ends whose slots its ports may use; widen its edge interval, add layers or remove fixed pins in the way",
                g.name
            )));
        };
        let run = work.run(e, j, k).unwrap_or_default();
        for (&m, &slot) in orders[e as usize].iter().zip(&run) {
            work.take(m, slot);
        }
    }
    Ok(())
}

fn place_mirrors(work: &mut Work<'_>) -> Result<(), Diagnostic> {
    let bound = work.bound;
    for &(a, b) in &bound.mirrors {
        let (wa, wb) = (
            work.want_of.get(a).copied().flatten(),
            work.want_of.get(b).copied().flatten(),
        );
        let open = |w: Option<usize>, work: &Work<'_>| w.filter(|&w| work.placed[w].is_none());
        match (open(wa, work), open(wb, work)) {
            (None, None) => {}
            (Some(w), None) | (None, Some(w)) => {
                let other = if Some(w) == wa { b } else { a };
                let Some(p) = work.point_of(other) else {
                    // The other port has no pin and gets none: nothing to mirror.
                    place_single_free(work, w)?;
                    continue;
                };
                let Some(edge) = edge_of(bound.boundary, p) else {
                    place_single_free(work, w)?;
                    continue;
                };
                let across = opposite(edge);
                let pos = along(edge, p);
                let k = work.edges[across as usize]
                    .clone()
                    .filter(|&k| {
                        !work.used[k] && SlotGrid::along(&work.slots[k]) == pos && work.allows(w, k)
                    })
                    .min_by_key(|&k| (work.cost(w, k), k));
                let Some(k) = k else {
                    return Err(no_slot(format!(
                        "mirrored pair {} and {}: the pin of one is at {pos} on the {} edge and the slot across from it on the {} edge is not free or not allowed for the other",
                        name_of(work, a),
                        name_of(work, b),
                        edge_name(edge),
                        edge_name(across)
                    )));
                };
                work.take(w, k);
            }
            (Some(first), Some(second)) => {
                let view = &*work;
                let best = (0..view.slots.len())
                    .into_par_iter()
                    .filter_map(|here| {
                        if view.used[here] || !view.allows(first, here) {
                            return None;
                        }
                        let index = mirror_of(view, view.slots[here].index)?;
                        let there = view.slots.binary_search_by_key(&index, |s| s.index).ok()?;
                        if view.used[there] || !view.allows(second, there) {
                            return None;
                        }
                        let cost = view.cost(first, here) + view.cost(second, there);
                        Some((cost, here, there))
                    })
                    .min();
                let Some((_, here, there)) = best else {
                    return Err(no_slot(format!(
                        "mirrored pair {} and {} has no two free slots across the boundary from each other that its ports may use",
                        name_of(work, a),
                        name_of(work, b)
                    )));
                };
                work.take(first, here);
                work.take(second, there);
            }
        }
    }
    Ok(())
}

/// The index of the slot across from slot index `m`.
fn mirror_of(w: &Work<'_>, m: u64) -> Option<u64> {
    w.grid.mirror(m)
}

fn name_of(work: &Work<'_>, port: usize) -> String {
    work.names
        .get(port)
        .cloned()
        .unwrap_or_else(|| format!("port {port}"))
}

/// Places one want on the free slot of lowest cost (a pair member whose partner has no pin).
fn place_single_free(work: &mut Work<'_>, w: usize) -> Result<(), Diagnostic> {
    let best = (0..work.slots.len())
        .filter(|&k| !work.used[k] && work.allows(w, k))
        .min_by_key(|&k| (work.cost(w, k), k));
    let Some(k) = best else {
        return Err(no_free(work, w));
    };
    work.take(w, k);
    Ok(())
}

fn no_free(work: &Work<'_>, w: usize) -> Diagnostic {
    no_slot(format!(
        "port {} has no free slot left that it may use (its edge interval, layer rule and move limit leave none)",
        name_of(work, work.wants[w].port)
    ))
}

fn place_nearest(work: &mut Work<'_>, singles: &[usize]) -> Result<(), Diagnostic> {
    // The free slots of each edge in rank order, with their free-slot index.
    let mut open: [BTreeSet<usize>; 4] = Default::default();
    let mut ranks: [Vec<i64>; 4] = Default::default();
    for e in Edge::ALL {
        let r = work.edges[e as usize].clone();
        ranks[e as usize] = r
            .clone()
            .map(|k| rank(e, SlotGrid::along(&work.slots[k])))
            .collect();
        open[e as usize] = r.filter(|&k| !work.used[k]).collect();
    }
    for &w in singles {
        let mut best: Option<(i64, usize)> = None;
        for e in Edge::ALL {
            let r = work.edges[e as usize].clone();
            if r.is_empty() {
                continue;
            }
            let target = rank(e, work.wants[w].anchor.centre_along(e) / 2);
            let split = r.start + ranks[e as usize].partition_point(|&x| x < target);
            let set = &open[e as usize];
            // The cost is convex along an edge, so the first usable slot on each side of the
            // target is the best on that side.
            let up = set.range(split..).find(|&&k| work.allows(w, k));
            let down = set.range(..split).rev().find(|&&k| work.allows(w, k));
            for &k in up.into_iter().chain(down) {
                let c = (work.cost(w, k), k);
                if best.is_none_or(|b| c < b) {
                    best = Some(c);
                }
            }
        }
        let Some((_, k)) = best else {
            return Err(no_free(work, w));
        };
        open[work.slots[k].edge as usize].remove(&k);
        work.take(w, k);
    }
    Ok(())
}

fn place_sections(work: &mut Work<'_>, singles: &[usize], per: usize) -> Result<usize, Diagnostic> {
    // The sections: the free slots of each edge cut into near-equal runs of at most `per`.
    let mut sections: Vec<Vec<usize>> = Vec::new();
    for e in Edge::ALL {
        let open: Vec<usize> = work.edges[e as usize]
            .clone()
            .filter(|&k| !work.used[k])
            .collect();
        let n = open.len().div_ceil(per);
        for i in 0..n {
            sections.push(open[i * open.len() / n..(i + 1) * open.len() / n].to_vec());
        }
    }
    let w = &*work;
    // The cost of each port in each section (its cheapest slot there), and for the ports with
    // rules or a move limit whether the section has a slot they may use.
    let costs: Vec<Vec<i64>> = singles
        .par_iter()
        .map(|&p| sections.iter().map(|s| w.best_in(p, s)).collect())
        .collect();
    let usable: Vec<Option<Vec<bool>>> = singles
        .par_iter()
        .map(|&p| {
            let r = w.bound.port_rules.get(w.wants[p].port);
            let restricted = w.wants[p].limit.is_some()
                || r.is_some_and(|r| r.region.is_some() || r.layers.is_some());
            restricted.then(|| {
                sections
                    .iter()
                    .map(|s| s.iter().any(|&k| w.allows(p, k)))
                    .collect()
            })
        })
        .collect();
    let members = section_step(w, singles, &sections, &costs, &usable)?;
    // The exact assignment of each section, in parallel.
    let solved: Vec<Result<Vec<(usize, usize)>, Diagnostic>> = sections
        .par_iter()
        .zip(&members)
        .map(|(slots, ports)| {
            if ports.is_empty() {
                return Ok(Vec::new());
            }
            let m = Matrix::from_fn(ports.len(), slots.len(), |(r, c)| {
                let (p, k) = (ports[r], slots[c]);
                if w.allows(p, k) { w.cost(p, k) } else { BIG }
            });
            let (_, cols) = kuhn_munkres_min(&m);
            ports
                .iter()
                .zip(cols)
                .map(|(&p, c)| {
                    let k = slots[c];
                    if w.allows(p, k) {
                        Ok((p, k))
                    } else {
                        Err(no_free(w, p))
                    }
                })
                .collect()
        })
        .collect();
    let count = sections.len();
    for r in solved {
        for (p, k) in r? {
            work.take(p, k);
        }
    }
    Ok(count)
}

/// The greedy section step, in port order: the ports of each section, given the cost of each
/// single in each section (`costs`) and, for the ports with rules, whether a section has a slot
/// they may use (`usable`). A port joins a section only when the ports of the section still
/// have distinct slots there that they may use: a matching of the ports to the slots (`owner`,
/// `slot_of`) is kept and grown by an augmenting path (Kuhn 1955) inside the section. When no
/// section takes a port that way, an augmenting path over all sections may move ports of other
/// sections, so the step fails only when no slot assignment exists.
fn section_step(
    w: &Work<'_>,
    singles: &[usize],
    sections: &[Vec<usize>],
    costs: &[Vec<i64>],
    usable: &[Option<Vec<bool>>],
) -> Result<Vec<Vec<usize>>, Diagnostic> {
    let mut section_of = vec![usize::MAX; w.slots.len()];
    for (s, slots) in sections.iter().enumerate() {
        for &k in slots {
            section_of[k] = s;
        }
    }
    let mut room: Vec<usize> = sections.iter().map(Vec::len).collect();
    let mut owner: Vec<Option<usize>> = vec![None; w.slots.len()];
    let mut slot_of: Vec<Option<usize>> = vec![None; w.wants.len()];
    let mut row_of: Vec<Option<usize>> = vec![None; w.wants.len()];
    for (i, &p) in singles.iter().enumerate() {
        row_of[p] = Some(i);
    }
    for (i, &p) in singles.iter().enumerate() {
        let mut order: Vec<usize> = (0..sections.len()).collect();
        order.sort_by_key(|&s| (costs[i][s], s));
        let mut took = order
            .into_iter()
            .filter(|&s| room[s] > 0 && usable[i].as_ref().is_none_or(|u| u[s]))
            .find_map(|s| augment(w, p, |_| sections[s].clone(), &mut owner, &mut slot_of));
        if took.is_none() {
            // Each port on the path looks at the sections in the order of its own cost.
            let by_cost = |q: usize| -> Vec<usize> {
                let Some(r) = row_of[q] else {
                    return Vec::new();
                };
                let mut order: Vec<usize> = (0..sections.len()).collect();
                order.sort_by_key(|&s| (costs[r][s], s));
                order
                    .into_iter()
                    .flat_map(|s| sections[s].iter().copied())
                    .collect()
            };
            took = augment(w, p, by_cost, &mut owner, &mut slot_of);
        }
        let Some(k) = took else {
            return Err(no_free(w, p));
        };
        room[section_of[k]] -= 1;
    }
    let mut members: Vec<Vec<usize>> = vec![Vec::new(); sections.len()];
    for &p in singles {
        if let Some(k) = slot_of[p] {
            members[section_of[k]].push(p);
        }
    }
    Ok(members)
}

/// Grows the matching of wants to free slots (`owner` of each slot, `slot_of` each want) by
/// want `p` along an augmenting path (breadth first; each want looks at the slots of
/// `candidates(want)` in that order, so the path is a function of the input). Returns the slot
/// that was free and is taken now, or `None` when no path exists; the matching then stays as it
/// was. Each want on the path moves to another slot it may use.
fn augment(
    w: &Work<'_>,
    p: usize,
    candidates: impl Fn(usize) -> Vec<usize>,
    owner: &mut [Option<usize>],
    slot_of: &mut [Option<usize>],
) -> Option<usize> {
    // The want each reached slot was reached from.
    let mut from: std::collections::BTreeMap<usize, usize> = std::collections::BTreeMap::new();
    let mut queue = std::collections::VecDeque::from([p]);
    while let Some(q) = queue.pop_front() {
        for k in candidates(q) {
            if from.contains_key(&k) || !w.allows(q, k) {
                continue;
            }
            from.insert(k, q);
            let Some(o) = owner[k] else {
                // Flip the path back to `p`.
                let mut at = k;
                loop {
                    let q = from[&at];
                    let before = slot_of[q];
                    owner[at] = Some(q);
                    slot_of[q] = Some(at);
                    match before {
                        Some(b) if q != p => at = b,
                        _ => return Some(k),
                    }
                }
            };
            queue.push_back(o);
        }
    }
    None
}

#[cfg(test)]
mod tests;
