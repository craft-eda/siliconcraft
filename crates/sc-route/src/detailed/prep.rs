//! What runs before the windows: the windows by cost, their colours, the pieces of each net and
//! the track of each wire that crosses a window edge.
//!
//! **Windows.** The cost of a `GCell` is the guide cells of the nets on it, plus
//! `PIN_COST` per terminal, plus one per fixed polygon. A k-d split (J. L. Bentley, CACM 1975,
//! doi 10.1145/361002.361007) cuts a box of `GCell`s across its longer side at the cost median
//! until its cost is at most `window_cost` or a side would drop below `window_min`. So windows
//! are small where the design is dense and large where it is empty, and they depend on the
//! design and the knobs only, never on the thread count.
//!
//! **Colours.** Two windows conflict when they come closer than a read and write of one can see
//! the other: `gap`. The conflict graph is coloured greedily in the key order of the windows
//! (lower-left `GCell`, then size).
//!
//! **Pieces.** A net's guide (the wires, vias and pin `GCell`s of its global route) falls apart at
//! the window edges. Each connected part in one window is a piece, whose terminals are the pins
//! in it and the points where a guide wire crosses the edge of the window. A terminal off the
//! guide gets an L of guide to the nearest `GCell` of the net.
//!
//! **Crossings.** Where a guide wire crosses a window edge the two windows must end at one point.
//! The window of the earlier colour chooses: any track of the wire's `GCell` row or column on its
//! layer, at the edge, is a stop of its search, and the point it reaches is stored. The window of
//! the later colour reads it as a fixed terminal. Two windows that share an edge never share a
//! colour, so this needs no track assignment before the windows and costs no barrier.
//!
//! **Serial parts.** The k-d split and the colouring take time in the windows, a small count
//! beside the routing they schedule. Everything else runs per net or per panel.

#![allow(
    clippy::many_single_char_names,
    clippy::items_after_statements,
    clippy::similar_names,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_possible_wrap,
    reason = "the notation of the graph: layers, lines, coordinates, states; GCell indexes are 16 bits, ranges below 2^31"
)]

use std::sync::atomic::{AtomicU32, Ordering};

use sc_api::diag::Diagnostic;
use sc_core::geom::{Point, Rect};
use sc_drc::Store;
use sc_kernel::try_map;

use super::graph::Kit;
use super::{DetailedNet, GWire};

/// The cost of a terminal in guide cells: a pin costs about a short search more than a guide
/// cell.
pub(super) const PIN_COST: u32 = 4;
/// The cost of another access point of a terminal that is off the tracks, in guide cells. Such a
/// point adds a line of its own on its layer and its coordinate on the one next to it, so the
/// nodes of a window grow with the square of its points: a window of cost `window_cost` holds at
/// most `window_cost / POINT_COST` of them, hence at most that many lines more than the tracks,
/// and the split sees them (`window_min` bounds a side, not the points: a window of the
/// smallest side with more points than that cannot be cut and reports `RTE0040` if it is too
/// large).
pub(super) const POINT_COST: u32 = 2;
/// Nets per task of the passes over nets.
const NET_GRAIN: usize = 1 << 10;

/// A window: a box of `GCell`s, corners included.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Window {
    /// The lowest column and row.
    pub lo: (u16, u16),
    /// The highest column and row.
    pub hi: (u16, u16),
    /// In DBU.
    pub rect: Rect,
    /// The colour.
    pub colour: u32,
}

/// The guide of a net after patching.
#[derive(Clone, Debug, Default)]
pub(super) struct NetGuide {
    /// The wires, merged per layer and line.
    pub wires: Vec<GWire>,
    /// Cells per layer: layer, column, row. Sorted, no repeats.
    pub cells: Vec<(u8, u16, u16)>,
    /// The `GCell` of each terminal.
    pub term_cell: Vec<(u16, u16)>,
    /// The other stored access points of each terminal that are off the tracks: each is a line of
    /// the window graph.
    pub term_alts: Vec<u32>,
    /// The mean of the terminals.
    pub wish: Point,
}

pub(super) fn cell_of(bounds: &[i32], v: i32) -> u16 {
    bounds
        .partition_point(|&b| b <= v)
        .clamp(1, bounds.len() - 1)
        .saturating_sub(1) as u16
}

fn first_of(kit: &Kit<'_>, horizontal: bool) -> u8 {
    kit.layers
        .iter()
        .position(|l| l.horizontal == horizontal)
        .unwrap_or(0) as u8
}

/// The guide of `net`: its wires merged per layer and line, with an L of guide from each terminal
/// off it to the nearest `GCell` on it.
pub(super) fn guide_of(kit: &Kit<'_>, net: &DetailedNet) -> NetGuide {
    let mut wires: Vec<GWire> = net.wires.clone();
    let term_cell: Vec<(u16, u16)> = net
        .terminals
        .iter()
        .map(|t| (cell_of(kit.xs, t.at.x), cell_of(kit.ys, t.at.y)))
        .collect();
    let mut on: Vec<(u16, u16)> = Vec::new();
    for &(l, line, lo, hi) in &wires {
        for c in lo..=hi {
            on.push(if kit.layers[usize::from(l)].horizontal {
                (c, line)
            } else {
                (line, c)
            });
        }
    }
    on.extend(net.vias.iter().map(|&(_, x, y)| (x, y)));
    on.sort_unstable();
    on.dedup();
    let (hz, vt) = (first_of(kit, true), first_of(kit, false));
    let mut extra_cells: Vec<(u16, u16)> = Vec::new();
    for &(cx, cy) in &term_cell {
        if on.binary_search(&(cx, cy)).is_ok() || extra_cells.contains(&(cx, cy)) {
            continue;
        }
        let near = on
            .iter()
            .chain(extra_cells.iter())
            .min_by_key(|&&(x, y)| (u32::from(x.abs_diff(cx)) + u32::from(y.abs_diff(cy)), x, y))
            .copied();
        if let Some((x, y)) = near {
            if x != cx {
                wires.push((hz, cy, x.min(cx), x.max(cx)));
            }
            if y != cy {
                wires.push((vt, x, y.min(cy), y.max(cy)));
            }
        }
        extra_cells.push((cx, cy));
    }
    // Merge the wires per layer and line.
    wires.sort_unstable();
    let mut merged: Vec<GWire> = Vec::with_capacity(wires.len());
    for w in wires {
        if let Some(m) = merged.last_mut()
            && m.0 == w.0
            && m.1 == w.1
            && w.2 <= m.3
        {
            m.3 = m.3.max(w.3);
            continue;
        }
        merged.push(w);
    }
    let mut cells: Vec<(u8, u16, u16)> = Vec::new();
    for &(l, line, lo, hi) in &merged {
        for c in lo..=hi {
            let (x, y) = if kit.layers[usize::from(l)].horizontal {
                (c, line)
            } else {
                (line, c)
            };
            cells.push((l, x, y));
        }
    }
    for &(l, x, y) in &net.vias {
        cells.push((l, x, y));
        cells.push((l + 1, x, y));
    }
    for (t, &(x, y)) in net.terminals.iter().zip(&term_cell) {
        cells.push((t.layer, x, y));
    }
    cells.sort_unstable();
    cells.dedup();
    let n = net.terminals.len().max(1) as i64;
    let sum = |f: fn(&Point) -> i32| -> i32 {
        (net.terminals
            .iter()
            .map(|t| i64::from(f(&t.at)))
            .sum::<i64>()
            / n) as i32
    };
    // Only a point off the tracks adds a line; one on a track adds none.
    let term_alts = (0..net.terminals.len())
        .map(|k| {
            net.alts.get(k).map_or(0, |a| {
                a.iter()
                    .filter(|t| !super::window::on_tracks(kit, t))
                    .count() as u32
            })
        })
        .collect();
    NetGuide {
        wires: merged,
        cells,
        term_cell,
        term_alts,
        wish: Point {
            x: sum(|p| p.x),
            y: sum(|p| p.y),
        },
    }
}

/// The cost per `GCell` of the guides and the fixed polygons, column first. Integer sums, so the
/// order of the tasks does not matter.
pub(super) fn cost_grid(
    kit: &Kit<'_>,
    guides: &[NetGuide],
    store: &Store,
) -> Result<Vec<u32>, Diagnostic> {
    let (nx, ny) = (kit.xs.len() - 1, kit.ys.len() - 1);
    let cost: Vec<AtomicU32> = (0..nx * ny).map(|_| AtomicU32::new(0)).collect();
    let add = |x: u16, y: u16, c: u32| {
        cost[usize::from(y) * nx + usize::from(x)].fetch_add(c, Ordering::Relaxed);
    };
    let ids: Vec<(usize, usize)> = (0..guides.len())
        .step_by(NET_GRAIN)
        .map(|s| (s, (s + NET_GRAIN).min(guides.len())))
        .collect();
    try_map(&ids, |_, &(s, e)| {
        for g in &guides[s..e] {
            for &(_, x, y) in &g.cells {
                add(x, y, 1);
            }
            for (&(x, y), &alts) in g.term_cell.iter().zip(&g.term_alts) {
                add(x, y, PIN_COST + POINT_COST * alts);
            }
        }
        Ok(())
    })?;
    store.visit_anchors(|p| add(cell_of(kit.xs, p.x), cell_of(kit.ys, p.y), 1))?;
    Ok(cost.into_iter().map(AtomicU32::into_inner).collect())
}

/// The windows of the grid: see the module docs. Sorted by lower-left `GCell`, then size.
pub(super) fn split_windows(
    kit: &Kit<'_>,
    cost: &[u32],
    limit: u64,
    min_side: u32,
) -> (Vec<Window>, Vec<u32>) {
    let (nx, ny) = (kit.xs.len() - 1, kit.ys.len() - 1);
    // The summed area table.
    let mut sum = vec![0u64; (nx + 1) * (ny + 1)];
    for y in 0..ny {
        for x in 0..nx {
            sum[(y + 1) * (nx + 1) + x + 1] = u64::from(cost[y * nx + x])
                + sum[y * (nx + 1) + x + 1]
                + sum[(y + 1) * (nx + 1) + x]
                - sum[y * (nx + 1) + x];
        }
    }
    let area = |x0: usize, y0: usize, x1: usize, y1: usize| {
        sum[(y1 + 1) * (nx + 1) + x1 + 1] + sum[y0 * (nx + 1) + x0]
            - sum[y0 * (nx + 1) + x1 + 1]
            - sum[(y1 + 1) * (nx + 1) + x0]
    };
    let min = (min_side as usize).max(1);
    let mut stack = vec![(0usize, 0usize, nx - 1, ny - 1)];
    let mut boxes = Vec::new();
    while let Some((x0, y0, x1, y1)) = stack.pop() {
        let c = area(x0, y0, x1, y1);
        let (w, h) = (x1 - x0 + 1, y1 - y0 + 1);
        let can_x = w >= 2 * min;
        let can_y = h >= 2 * min;
        if c <= limit || (!can_x && !can_y) {
            boxes.push((x0, y0, x1, y1));
            continue;
        }
        if (w >= h && can_x) || !can_y {
            // The cut with the two sides nearest equal in cost, inside the size bound.
            let mut cut = x0 + min - 1;
            while cut < x1 - min && area(x0, y0, cut, y1) * 2 < c {
                cut += 1;
            }
            stack.push((x0, y0, cut, y1));
            stack.push((cut + 1, y0, x1, y1));
        } else {
            let mut cut = y0 + min - 1;
            while cut < y1 - min && area(x0, y0, x1, cut) * 2 < c {
                cut += 1;
            }
            stack.push((x0, y0, x1, cut));
            stack.push((x0, cut + 1, x1, y1));
        }
    }
    boxes.sort_unstable_by_key(|&(x0, y0, x1, y1)| (y0, x0, y1, x1));
    let mut of = vec![0u32; nx * ny];
    let mut out = Vec::with_capacity(boxes.len());
    for (k, &(x0, y0, x1, y1)) in boxes.iter().enumerate() {
        for y in y0..=y1 {
            of[y * nx + x0..=y * nx + x1].fill(k as u32);
        }
        out.push(Window {
            lo: (x0 as u16, y0 as u16),
            hi: (x1 as u16, y1 as u16),
            rect: Rect {
                lo: Point {
                    x: kit.xs[x0],
                    y: kit.ys[y0],
                },
                hi: Point {
                    x: kit.xs[x1 + 1],
                    y: kit.ys[y1 + 1],
                },
            },
            colour: 0,
        });
    }
    (out, of)
}

/// The least distance between two windows of one colour. A window writes metal up to the
/// `overhang` past its edge (a via pad, the end of a wire, an access via a pin takes) and reads up
/// to the largest halo of a rule past that: `w >= 2 * overhang + halo`, where the halo is at least
/// the largest spacing.
pub(super) fn gap(kit: &Kit<'_>) -> i32 {
    let overhang = kit
        .pairs
        .iter()
        .flat_map(|p| {
            [
                -p.bottom.lo.x,
                p.bottom.hi.x,
                -p.bottom.lo.y,
                p.bottom.hi.y,
                -p.top.lo.x,
                p.top.hi.x,
                -p.top.lo.y,
                p.top.hi.y,
            ]
        })
        .max()
        .unwrap_or(0)
        .max(kit.extent);
    2 * overhang + kit.tech.max_halo()
}

/// Per window the windows within reach; the colours are set in `windows`.
pub(super) fn colour(
    kit: &Kit<'_>,
    windows: &mut [Window],
    of: &[u32],
) -> Result<(Vec<Vec<u32>>, u32), Diagnostic> {
    let g = gap(kit);
    let (nx, ny) = (kit.xs.len() - 1, kit.ys.len() - 1);
    let snapshot: Vec<Window> = windows.to_vec();
    let ids: Vec<u32> = (0..windows.len() as u32).collect();
    // A cell range holds every window within the gap; the scan is the windows' own cells.
    let neighbours = try_map(&ids, |_, &k| {
        let w = snapshot[k as usize];
        let x0 = cell_of(kit.xs, w.rect.lo.x - g) as usize;
        let y0 = cell_of(kit.ys, w.rect.lo.y - g) as usize;
        let x1 = (cell_of(kit.xs, w.rect.hi.x + g) as usize).min(nx - 1);
        let y1 = (cell_of(kit.ys, w.rect.hi.y + g) as usize).min(ny - 1);
        let mut v: Vec<u32> = Vec::new();
        for y in y0..=y1 {
            for x in x0..=x1 {
                let o = of[y * nx + x];
                if o != k {
                    v.push(o);
                }
            }
        }
        v.sort_unstable();
        v.dedup();
        v.retain(|&o| {
            let r = snapshot[o as usize].rect;
            let dx = (r.lo.x - w.rect.hi.x).max(w.rect.lo.x - r.hi.x);
            let dy = (r.lo.y - w.rect.hi.y).max(w.rect.lo.y - r.hi.y);
            dx < g && dy < g
        });
        Ok(v)
    })?;
    let mut colours = 0u32;
    let mut taken: Vec<u32> = Vec::new();
    for k in 0..windows.len() {
        taken.clear();
        taken.extend(
            neighbours[k]
                .iter()
                .filter(|&&o| (o as usize) < k)
                .map(|&o| windows[o as usize].colour),
        );
        taken.sort_unstable();
        taken.dedup();
        let mut c = 0;
        for &t in &taken {
            if t == c {
                c += 1;
            }
        }
        windows[k].colour = c;
        colours = colours.max(c + 1);
    }
    Ok((neighbours, colours))
}

/// A connected part of a net's guide inside one window.
#[derive(Clone, Debug)]
pub(super) struct Piece {
    /// The net index.
    pub net: u32,
    /// The window.
    pub window: u32,
    /// The terminals in it, by index into the net.
    pub pins: Vec<u32>,
    /// The crossings on its edge, by global index.
    pub crosses: Vec<u32>,
    /// Its guide cells: layer, column, row.
    pub cells: Vec<(u8, u16, u16)>,
    /// Its box of `GCell`s: terminals and guide.
    pub lo: (u16, u16),
    /// The highest column and row of the box.
    pub hi: (u16, u16),
    /// The mean terminal of the net: where a free crossing wants its track.
    pub wish: Point,
}

/// Where a guide wire crosses a window edge.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Crossing {
    /// The layer.
    pub layer: u8,
    /// Its `GCell` row (horizontal layer) or column.
    pub line: u16,
    /// The lower `GCell` along the line: the edge is the upper boundary of it.
    pub at: u16,
}

/// The pieces of a net and its crossings. Crossing indexes in the pieces are local to the net.
#[derive(Clone, Debug, Default)]
pub(super) struct NetPieces {
    /// The pieces.
    pub pieces: Vec<Piece>,
    /// The crossings.
    pub crossings: Vec<Crossing>,
}

/// Splits net `n` at the window edges.
pub(super) fn pieces_of(kit: &Kit<'_>, n: u32, g: &NetGuide, of: &[u32]) -> NetPieces {
    let nx = kit.xs.len() - 1;
    let win = |x: u16, y: u16| of[usize::from(y) * nx + usize::from(x)];
    // The GCells of the net as a dense index.
    let mut cells: Vec<(u16, u16)> = g.cells.iter().map(|&(_, x, y)| (x, y)).collect();
    cells.extend(g.term_cell.iter().copied());
    cells.sort_unstable();
    cells.dedup();
    let idx = |c: (u16, u16)| cells.binary_search(&c).unwrap_or(0);
    let mut parent: Vec<u32> = (0..cells.len() as u32).collect();
    fn find(p: &mut [u32], mut a: u32) -> u32 {
        while p[a as usize] != a {
            p[a as usize] = p[p[a as usize] as usize];
            a = p[a as usize];
        }
        a
    }
    let mut out = NetPieces::default();
    // Per crossing its two cells.
    let mut ends: Vec<((u16, u16), (u16, u16))> = Vec::new();
    for &(l, line, lo, hi) in &g.wires {
        let horizontal = kit.layers[usize::from(l)].horizontal;
        let at_cell = |c: u16| if horizontal { (c, line) } else { (line, c) };
        for c in lo..hi {
            let (a, b) = (at_cell(c), at_cell(c + 1));
            if win(a.0, a.1) == win(b.0, b.1) {
                let (i, j) = (idx(a) as u32, idx(b) as u32);
                let (i, j) = (find(&mut parent, i), find(&mut parent, j));
                if i != j {
                    parent[i.max(j) as usize] = i.min(j);
                }
            } else {
                out.crossings.push(Crossing {
                    layer: l,
                    line,
                    at: c,
                });
                ends.push((a, b));
            }
        }
    }
    // A piece per set of cells.
    let roots: Vec<u32> = (0..cells.len() as u32)
        .map(|c| find(&mut parent, c))
        .collect();
    let mut slot: Vec<u32> = vec![u32::MAX; cells.len()];
    let at_root = |c: (u16, u16)| roots[idx(c)] as usize;
    for (k, &(x, y)) in cells.iter().enumerate() {
        let r = roots[k] as usize;
        if slot[r] == u32::MAX {
            slot[r] = out.pieces.len() as u32;
            out.pieces.push(Piece {
                net: n,
                window: win(x, y),
                pins: Vec::new(),
                crosses: Vec::new(),
                cells: Vec::new(),
                lo: (x, y),
                hi: (x, y),
                wish: g.wish,
            });
        }
        let p = &mut out.pieces[slot[r] as usize];
        p.lo = (p.lo.0.min(x), p.lo.1.min(y));
        p.hi = (p.hi.0.max(x), p.hi.1.max(y));
    }
    for &(l, x, y) in &g.cells {
        out.pieces[slot[at_root((x, y))] as usize]
            .cells
            .push((l, x, y));
    }
    for (t, &c) in g.term_cell.iter().enumerate() {
        out.pieces[slot[at_root(c)] as usize].pins.push(t as u32);
    }
    for (k, &(a, b)) in ends.iter().enumerate() {
        out.pieces[slot[at_root(a)] as usize].crosses.push(k as u32);
        out.pieces[slot[at_root(b)] as usize].crosses.push(k as u32);
    }
    out
}

/// The centre of the panel of a crossing at its edge, to size a piece.
pub(super) fn cross_centre(kit: &Kit<'_>, c: Crossing) -> Point {
    let line = usize::from(c.line);
    let at = usize::from(c.at) + 1;
    if kit.layers[usize::from(c.layer)].horizontal {
        Point {
            x: kit.xs[at],
            y: i32::midpoint(kit.ys[line], kit.ys[line + 1]),
        }
    } else {
        Point {
            x: i32::midpoint(kit.xs[line], kit.xs[line + 1]),
            y: kit.ys[at],
        }
    }
}
