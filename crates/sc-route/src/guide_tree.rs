//! The connecting tree of a net inside its route guide.
//!
//! A guide from another global router is a region that the detailed router may use, often with
//! patches around the pins, not a route. [`region_tree`] takes the `GCell`s of the guide of one
//! net, on their layers, and the `GCell`s of its pins, and returns one tree inside the region
//! that joins the pins: the guide is the space of the search of detailed routing, the route is a
//! path in it (A. B. Kahng, L. Wang, B. Xu, "`TritonRoute`: The Open-Source Detailed Router", IEEE TCAD 40(3), 2021).
//!
//! The graph has a node per `GCell` and layer of the region. A wire step goes to the next `GCell`
//! along the direction of its layer, a via step to the same `GCell` on the next layer. The tree
//! is the shortest-path heuristic for the Steiner problem in graphs (H. Takahashi, A. Matsuyama, "An Approximate Solution for the Steiner Problem in Graphs", Math. Japonica 24(6), 1980): start from
//! the first pin, then add the shortest path from the tree to the nearest pin not yet in it,
//! until every pin is in. Ties go to the lowest node, so the tree depends on the region and the
//! pins only. A wire step costs [`WIRE`] and a via step [`VIA`], the default of
//! `route.estimate.via_gcells` of a `GCell` side.
//!
//! **Parallel work.** The function is the unit of work of one net; its caller runs nets in
//! parallel. Its memory is the region of the net, indexed locally: it never sizes an array by the
//! grid. Its work grows with the pins times the region (one search per pin).

use std::cmp::Reverse;
use std::collections::BinaryHeap;

use crate::groute::{GViaRow, GWire};

/// The cost of a wire step between two `GCell`s.
pub const WIRE: u32 = 1000;
/// The cost of a via step, 0.435 of a `GCell` side.
pub const VIA: u32 = 435;

/// One rectangle of a guide in `GCell`s: layer, first and last column, first and last row.
pub type CellRect = (u8, u16, u16, u16, u16);

/// The tree of one net.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct RegionTree {
    /// The wires, sorted, one per straight run.
    pub wires: Vec<GWire>,
    /// The vias, sorted.
    pub vias: Vec<GViaRow>,
    /// The pins left out: the pin `GCell` is not in the region, or no path in the region joins it
    /// to the tree.
    pub unreached: u32,
}

const NONE: u32 = u32::MAX;

fn key(l: u8, x: u16, y: u16) -> u64 {
    (u64::from(l) << 32) | (u64::from(x) << 16) | u64::from(y)
}

#[allow(clippy::cast_possible_truncation, reason = "the fields of the key")]
fn unkey(k: u64) -> (u8, u16, u16) {
    ((k >> 32) as u8, (k >> 16) as u16, k as u16)
}

/// The number of `GCell`s of the rectangles: the work of [`region_tree`] before its searches.
#[must_use]
pub fn area(rects: &[CellRect]) -> u64 {
    rects
        .iter()
        .map(|&(_, x0, x1, y0, y1)| u64::from(x1 - x0 + 1) * u64::from(y1 - y0 + 1))
        .sum()
}

/// The sorted keys of the `GCell`s of the rectangles, without repeats.
fn region_keys(rects: &[CellRect]) -> Vec<u64> {
    let mut keys: Vec<u64> = Vec::new();
    for &(l, x0, x1, y0, y1) in rects {
        for x in x0..=x1 {
            for y in y0..=y1 {
                keys.push(key(l, x, y));
            }
        }
    }
    keys.sort_unstable();
    keys.dedup();
    keys
}

/// The wires of the wire steps `(layer, line, first cell)`: touching steps make one run.
fn runs_of(mut steps: Vec<(u8, u16, u16)>) -> Vec<GWire> {
    steps.sort_unstable();
    let mut wires: Vec<GWire> = Vec::new();
    for (l, line, at) in steps {
        if let Some(w) = wires.last_mut()
            && (w.0, w.1) == (l, line)
            && w.3 == at
        {
            w.3 = at + 1;
            continue;
        }
        wires.push((l, line, at, at + 1));
    }
    wires
}

/// The tree grown so far: its nodes, wire steps `(layer, line, first cell)` and vias.
struct Grown {
    in_tree: Vec<bool>,
    tree: Vec<u32>,
    steps: Vec<(u8, u16, u16)>,
    vias: Vec<GViaRow>,
}

impl Grown {
    /// Adds the path from `found` back to the tree.
    fn add_path(&mut self, keys: &[u64], horizontal: &[bool], parent: &[u32], found: u32) {
        let mut v = found;
        while !self.in_tree[v as usize] {
            let u = parent[v as usize];
            self.in_tree[v as usize] = true;
            self.tree.push(v);
            let (lv, xv, yv) = unkey(keys[v as usize]);
            let (lu, xu, yu) = unkey(keys[u as usize]);
            if lv == lu {
                if horizontal[usize::from(lv)] {
                    self.steps.push((lv, yv, xv.min(xu)));
                } else {
                    self.steps.push((lv, xv, yv.min(yu)));
                }
            } else {
                self.vias.push((lv.min(lu), xv, yv));
            }
            v = u;
        }
    }
}

/// The tree of the net with the guide `rects` that joins `pins` (`GCell`s, in any order).
/// `horizontal` is the direction of each layer.
#[must_use]
pub fn region_tree(horizontal: &[bool], rects: &[CellRect], pins: &[(u16, u16)]) -> RegionTree {
    let keys = region_keys(rects);
    #[allow(
        clippy::cast_possible_truncation,
        reason = "a region has fewer than 2^32 cells"
    )]
    let find = |k: u64| keys.binary_search(&k).ok().map(|i| i as u32);
    let mut pins = pins.to_vec();
    pins.sort_unstable();
    pins.dedup();
    let mut out = RegionTree::default();
    // A pin joins the tree at its lowest layer in the region.
    let mut goals: Vec<u32> = Vec::new();
    for &(x, y) in &pins {
        let at =
            (0..horizontal.len()).find_map(|l| find(key(u8::try_from(l).unwrap_or(u8::MAX), x, y)));
        match at {
            Some(n) => goals.push(n),
            None => out.unreached += 1,
        }
    }
    if goals.len() < 2 {
        return out;
    }
    let n = keys.len();
    let mut is_goal = vec![false; n];
    for &g in &goals[1..] {
        is_goal[g as usize] = true;
    }
    let mut grown = Grown {
        in_tree: vec![false; n],
        tree: vec![goals[0]],
        steps: Vec::new(),
        vias: Vec::new(),
    };
    grown.in_tree[goals[0] as usize] = true;
    let mut dist = vec![u32::MAX; n];
    let mut parent = vec![NONE; n];
    let mut touched: Vec<u32> = Vec::new();
    let mut heap: BinaryHeap<Reverse<(u32, u32)>> = BinaryHeap::new();
    let mut left = goals.len() - 1;
    while left > 0 {
        for &t in &touched {
            dist[t as usize] = u32::MAX;
            parent[t as usize] = NONE;
        }
        touched.clear();
        heap.clear();
        for &t in &grown.tree {
            dist[t as usize] = 0;
            touched.push(t);
            heap.push(Reverse((0, t)));
        }
        let mut found = NONE;
        while let Some(Reverse((d, u))) = heap.pop() {
            if d > dist[u as usize] {
                continue;
            }
            if is_goal[u as usize] && !grown.in_tree[u as usize] {
                found = u;
                break;
            }
            let (l, x, y) = unkey(keys[u as usize]);
            let mut relax = |nb: Option<u32>, cost: u32| {
                if let Some(v) = nb {
                    let nd = d + cost;
                    if nd < dist[v as usize] {
                        if dist[v as usize] == u32::MAX {
                            touched.push(v);
                        }
                        dist[v as usize] = nd;
                        parent[v as usize] = u;
                        heap.push(Reverse((nd, v)));
                    }
                }
            };
            if horizontal[usize::from(l)] {
                relax(x.checked_sub(1).and_then(|p| find(key(l, p, y))), WIRE);
                relax(x.checked_add(1).and_then(|p| find(key(l, p, y))), WIRE);
            } else {
                relax(y.checked_sub(1).and_then(|p| find(key(l, x, p))), WIRE);
                relax(y.checked_add(1).and_then(|p| find(key(l, x, p))), WIRE);
            }
            relax(l.checked_sub(1).and_then(|p| find(key(p, x, y))), VIA);
            relax(l.checked_add(1).and_then(|p| find(key(p, x, y))), VIA);
        }
        if found == NONE {
            out.unreached += u32::try_from(left).unwrap_or(u32::MAX);
            break;
        }
        grown.add_path(&keys, horizontal, &parent, found);
        is_goal[found as usize] = false;
        left -= 1;
    }
    out.wires = runs_of(grown.steps);
    grown.vias.sort_unstable();
    grown.vias.dedup();
    out.vias = grown.vias;
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const H: [bool; 3] = [true, false, true];

    /// A 3x3 patch on layer 0 around each pin and a row between them.
    fn patched(x0: u16, x1: u16, y: u16) -> Vec<CellRect> {
        vec![
            (0, x0 - 1, x0 + 1, y - 1, y + 1),
            (0, x1 - 1, x1 + 1, y - 1, y + 1),
            (0, x0, x1, y, y),
        ]
    }

    #[test]
    fn patches_around_pins_read_as_the_path_between_them() {
        let t = region_tree(&H, &patched(2, 12, 3), &[(2, 3), (12, 3)]);
        assert_eq!(t.wires, [(0, 3, 2, 12)]);
        assert_eq!(t.vias, []);
        assert_eq!(t.unreached, 0);
    }

    #[test]
    fn a_loop_reads_as_a_tree() {
        // Two rows of layer 0 joined at both ends by a column of layer 1: a loop of 6 + 4 + 6 + 4
        // steps. Both ways round have the same length, so the lowest node decides.
        let rects = [
            (0, 0, 6, 0, 0),
            (0, 0, 6, 4, 4),
            (1, 0, 0, 0, 4),
            (1, 6, 6, 0, 4),
            (0, 0, 0, 0, 0),
            (0, 6, 6, 0, 0),
            (0, 0, 0, 4, 4),
            (0, 6, 6, 4, 4),
        ];
        let t = region_tree(&H, &rects, &[(0, 0), (6, 4)]);
        assert_eq!(t.unreached, 0);
        let wire: u32 = t.wires.iter().map(|w| u32::from(w.3 - w.2)).sum();
        assert_eq!(wire, 10);
        assert_eq!(t.vias.len(), 2);
        assert_eq!(t, region_tree(&H, &rects, &[(6, 4), (0, 0)]));
    }

    #[test]
    fn pins_the_region_does_not_join_are_counted() {
        let rects = [(0, 0, 3, 0, 0), (0, 8, 9, 0, 0)];
        let t = region_tree(&H, &rects, &[(0, 0), (3, 0), (9, 0), (5, 5)]);
        assert_eq!(t.wires, [(0, 0, 0, 3)]);
        assert_eq!(t.unreached, 2);
    }

    #[test]
    fn a_three_pin_net_shares_the_trunk() {
        let rects = [
            (0, 0, 8, 2, 2),
            (1, 4, 4, 0, 2),
            (0, 4, 4, 0, 0),
            (0, 4, 4, 2, 2),
        ];
        let t = region_tree(&H, &rects, &[(0, 2), (8, 2), (4, 0)]);
        assert_eq!(t.unreached, 0);
        assert_eq!(t.wires.iter().map(|w| w.3 - w.2).sum::<u16>(), 8 + 2);
    }
}
