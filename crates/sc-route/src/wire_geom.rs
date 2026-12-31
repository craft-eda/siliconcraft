//! The wire of a net from its stored global route and the real positions of its pins.
//!
//! The stored route says which layer and which `GCell`s each run uses and where runs join; it
//! does not say where in a `GCell`. This module puts the geometry back, with the pins where they
//! are:
//!
//! - A run is a straight wire on its layer. Its coordinate across its direction is free in its
//!   row or column of `GCell`s; its ends are the points where it meets what it joins: a pin
//!   (the along coordinate of the pin) or a run of the other direction that a via joins it to
//!   (the across coordinate of that run, which is where the two cross). A run is as long as the
//!   distance between the first and the last of the points it meets, so a net across one `GCell`
//!   edge is as long as the distance between its pins and not a whole `GCell`.
//! - A pin that lies off its run is joined by a stub across the run, as long as the distance.
//! - The free coordinates minimise the total length of the net: each is the point that
//!   minimises the sum of the lengths of the runs it joins and the stubs on it (for a pin it
//!   is the median of the pins' coordinates). They are found by sweeping the runs in order
//!   four times, each at the best of its candidate points (the ends of the intervals the other
//!   runs span, the pin coordinates and the ends of its span; at most 64 candidates, the median
//!   of them beyond that).
//! - A net with no stored wire (its pins share one `GCell`) is the Steiner tree of its pins, the
//!   tree of the timer's estimate (`sc_steiner`, minimum length), each edge a horizontal part
//!   then a vertical part, on the lowest horizontal and the lowest vertical layer of the route.
//!
//! The length in each `GCell` is cut at the `GCell` edges and priced at the rate of its layer
//! there ([`sc_grid::rates::RateField`]); a run is its width longer than its centre line, as
//! the extraction takes it. Vias add the resistance of their stack and no capacitance.
//!
//! Work: one task per chunk of nets, each net sorted by its own wires; the result is in net
//! order and the same at any thread count.

use sc_api::diag::Diagnostic;
use sc_core::geom::Point;
use sc_grid::rates::RateField;
use sc_kernel::try_map;
use sc_steiner::{Lut, SteinerKnobs, steiner};

use crate::grid::RouteGrid;
use crate::groute::{Groute, NetRoute};
use crate::wire_model::NetRc;

/// The nets per task.
const NET_CHUNK: usize = 128;
/// The candidate points of one free coordinate beyond which the median is taken.
const MAX_CANDIDATES: usize = 64;
/// Sweeps over the runs of a net.
const SWEEPS: usize = 4;

/// The pins of a net in DBU, pushed by the caller: `pins(net, out)`.
pub type Pins<'a> = &'a (dyn Fn(u32, &mut Vec<(i64, i64)>) + Sync);

/// One run of a net.
struct Run {
    layer: usize,
    horizontal: bool,
    line: usize,
    cells: (usize, usize),
    /// The span across the run in DBU (the row or column of `GCell`s).
    span: (i64, i64),
    /// The coordinate across the run.
    across: i64,
    /// The pins joined as (along, across).
    pins: Vec<(i64, i64)>,
    /// The runs joined by a via.
    joins: Vec<usize>,
    /// The runs of the same direction a stack of vias joins it to, with the span along the
    /// runs of the cell of the stack.
    peers: Vec<(usize, (i64, i64))>,
}

/// The expected capacitance and resistance of every routed net of `groute` from the real pins
/// (see the module documentation), in net order. Nets with no route of their own and no
/// stored wire are summed from the tree of their pins when `pins` gives two or more.
///
/// # Errors
/// `STN0001` when the tables of the Steiner builder are damaged.
pub fn net_rcs_pins(
    groute: &Groute,
    grid: &RouteGrid,
    field: &RateField,
    pins: Pins<'_>,
) -> Result<Vec<NetRc>, Diagnostic> {
    let lut = Lut::load()?;
    let knobs = SteinerKnobs::min_length();
    let routes: Vec<NetRoute<'_>> = groute.routes().collect();
    let chunks: Vec<usize> = (0..routes.len().div_ceil(NET_CHUNK)).collect();
    let parts = try_map(&chunks, |_, &c| {
        let mut out = Vec::new();
        let mut at = Vec::new();
        for r in &routes[c * NET_CHUNK..((c + 1) * NET_CHUNK).min(routes.len())] {
            at.clear();
            pins(r.net, &mut at);
            let mut rc = NetRc {
                net: r.net,
                len_um: vec![0.0; field.layers().len()],
                ..NetRc::default()
            };
            if r.wires.is_empty() {
                tree_net(&at, grid, field, &knobs, lut, &mut rc);
            } else {
                wired_net(r, &at, grid, field, &mut rc);
            }
            out.push(rc);
        }
        Ok(out)
    })?;
    Ok(parts.into_iter().flatten().collect())
}

/// The resistance of the via stack between the route layers `a` and `b`.
fn stack(field: &RateField, a: usize, b: usize) -> f64 {
    let (lo, hi) = (a.min(b), a.max(b));
    (lo..hi).map(|l| field.layers()[l].via_up_kohm).sum()
}

/// The resistance of the stack from a pin (on the pin layer, below the route) to `layer`.
fn pin_stack(field: &RateField, layer: usize) -> f64 {
    field.layers()[0].via_down_kohm + stack(field, 0, layer)
}

/// Adds the landing pads of a via stack at (`x`, `y`): one width of wire on every layer of the
/// stack between the layers `a` and `b` that carries no run of its own there.
fn pads(
    rc: &mut NetRc,
    grid: &RouteGrid,
    field: &RateField,
    (a, b): (usize, usize),
    (x, y): (i64, i64),
) {
    let [ax, ay] = grid.tiles().axis();
    let tile = grid.tiles().index(ax.at(x), ay.at(y));
    for l in a.min(b) + 1..a.max(b) {
        add(rc, field, l, tile, field.layers()[l].width_um);
    }
}

/// Adds `um` of wire on `layer` at `tile`.
fn add(rc: &mut NetRc, field: &RateField, layer: usize, tile: usize, um: f64) {
    #[allow(clippy::cast_possible_truncation, reason = "below MAX_TILES")]
    let t = tile as u32;
    rc.c_ff += um * field.c_per_um(layer, t);
    rc.r_kohm += um * field.layers()[layer].r_kohm_per_um;
    rc.len_um[layer] += um;
}

/// Adds the straight wire between `a` and `b` (DBU, along one axis) on `layer`, cut at the
/// `GCell` edges, with the width of the layer added at its two ends.
#[allow(clippy::too_many_arguments, reason = "a segment and where it lies")]
fn add_segment(
    rc: &mut NetRc,
    grid: &RouteGrid,
    field: &RateField,
    layer: usize,
    horizontal: bool,
    fixed: i64,
    (a, b): (i64, i64),
) {
    let [ax, ay] = grid.tiles().axis();
    let (along, across) = if horizontal { (ax, ay) } else { (ay, ax) };
    let (lo, hi) = (a.min(b), a.max(b));
    let j = across.at(fixed);
    let tile = |i: usize| {
        if horizontal {
            grid.tiles().index(i, j)
        } else {
            grid.tiles().index(j, i)
        }
    };
    #[allow(clippy::cast_precision_loss, reason = "a length in DBU")]
    let long = (hi - lo) as f64 / 1000.0 >= field.source_min_um(layer);
    let (i0, i1) = (along.at(lo), along.at(hi));
    for i in i0..=i1 {
        let s0 = along.start(i).max(lo);
        let s1 = (along.start(i) + along.len(i)).min(hi);
        if s1 > s0 {
            #[allow(clippy::cast_precision_loss, reason = "a length in DBU")]
            add(rc, field, layer, tile(i), (s1 - s0) as f64 / 1000.0);
            if long {
                #[allow(
                    clippy::cast_possible_truncation,
                    clippy::cast_precision_loss,
                    reason = "below MAX_TILES; a length in DBU"
                )]
                {
                    let t = tile(i) as u32;
                    rc.c_ff += (s1 - s0) as f64 / 1000.0 * field.c_src_per_um(layer, t);
                }
            }
        }
    }
    let half = field.layers()[layer].width_um / 2.0;
    add(rc, field, layer, tile(i0), half);
    add(rc, field, layer, tile(i1), half);
}

/// The lowest horizontal layer of the route, where a tree without runs starts.
fn h_layer(grid: &RouteGrid) -> usize {
    usize::from(grid.lowest()[0])
}

/// A net with no stored wire: the tree of its pins.
fn tree_net(
    at: &[(i64, i64)],
    grid: &RouteGrid,
    field: &RateField,
    knobs: &SteinerKnobs,
    lut: &Lut,
    rc: &mut NetRc,
) {
    if at.len() < 2 {
        return;
    }
    let pts: Vec<(Point, u32)> = at
        .iter()
        .enumerate()
        .filter_map(|(k, &(x, y))| {
            Some((
                Point {
                    x: i32::try_from(x).ok()?,
                    y: i32::try_from(y).ok()?,
                },
                u32::try_from(k).ok()?,
            ))
        })
        .collect();
    for _ in at {
        rc.r_kohm += pin_stack(field, h_layer(grid));
    }
    let tree = steiner(&pts, knobs, lut);
    let [h, v] = grid.lowest();
    let (h, v) = (usize::from(h), usize::from(v));
    for &(p, q) in &tree.edges {
        let (a, b) = (tree.nodes[p as usize], tree.nodes[q as usize]);
        let (ax, ay, bx, by) = (
            i64::from(a.x),
            i64::from(a.y),
            i64::from(b.x),
            i64::from(b.y),
        );
        if ax != bx {
            add_segment(rc, grid, field, h, true, ay, (ax, bx));
        }
        if ay != by {
            add_segment(rc, grid, field, v, false, bx, (ay, by));
        }
        if ax != bx && ay != by {
            let (lo, hi) = (h.min(v), h.max(v));
            for l in lo..hi {
                rc.r_kohm += field.layers()[l].via_up_kohm;
            }
        }
    }
}

/// The median of `v` (the lower one for an even count); `None` for none.
fn median(v: &mut [i64]) -> Option<i64> {
    if v.is_empty() {
        return None;
    }
    v.sort_unstable();
    Some(v[(v.len() - 1) / 2])
}

/// A net with stored wires.
#[allow(
    clippy::too_many_lines,
    clippy::many_single_char_names,
    reason = "runs, joins, pins, sweeps, sums in order; k and q index runs, p a pin, g a group"
)]
fn wired_net(
    r: &NetRoute<'_>,
    at: &[(i64, i64)],
    grid: &RouteGrid,
    field: &RateField,
    rc: &mut NetRc,
) {
    let [ax, ay] = grid.tiles().axis();
    let mut runs: Vec<Run> = r
        .wires
        .iter()
        .map(|&(l, line, a, b)| {
            let layer = usize::from(l);
            let horizontal = grid.horizontal(layer);
            let line = usize::from(line);
            let span = if horizontal {
                (ay.start(line), ay.start(line) + ay.len(line))
            } else {
                (ax.start(line), ax.start(line) + ax.len(line))
            };
            Run {
                layer,
                horizontal,
                line,
                cells: (usize::from(a), usize::from(b)),
                span,
                across: span.0 + (span.1 - span.0) / 2,
                pins: Vec::new(),
                joins: Vec::new(),
                peers: Vec::new(),
            }
        })
        .collect();
    let covers = |w: &Run, col: usize, row: usize| {
        let (a, b) = w.cells;
        if w.horizontal {
            w.line == row && a <= col && col <= b
        } else {
            w.line == col && a <= row && row <= b
        }
    };
    // The runs a stack of vias joins: the vias of one cell that touch form a stack, and every
    // run of the net that crosses the cell on a layer of the stack is joined to the runs of
    // the other direction on the others (a stack may pass a layer with no run).
    let mut cells: Vec<(usize, usize, usize)> = r
        .vias
        .iter()
        .map(|&(l, col, row)| (usize::from(col), usize::from(row), usize::from(l)))
        .collect();
    cells.sort_unstable();
    cells.dedup();
    let mut i = 0;
    while i < cells.len() {
        let (col, row, _) = cells[i];
        let mut j = i;
        while j < cells.len() && cells[j].0 == col && cells[j].1 == row {
            j += 1;
        }
        // The vias of this cell, by lower layer: split into stacks of consecutive layers.
        let mut k = i;
        while k < j {
            let first = cells[k].2;
            let mut last = first;
            while k + 1 < j && cells[k + 1].2 == last + 1 {
                k += 1;
                last = cells[k].2;
            }
            k += 1;
            let members: Vec<usize> = (0..runs.len())
                .filter(|&q| {
                    runs[q].layer >= first
                        && runs[q].layer <= last + 1
                        && covers(&runs[q], col, row)
                })
                .collect();
            for &p in &members {
                for &q in &members {
                    if p >= q {
                        continue;
                    }
                    if runs[p].horizontal != runs[q].horizontal {
                        if !runs[p].joins.contains(&q) {
                            runs[p].joins.push(q);
                            runs[q].joins.push(p);
                        }
                    } else if !runs[p].peers.iter().any(|x| x.0 == q) {
                        let span = if runs[p].horizontal {
                            (ax.start(col), ax.start(col) + ax.len(col))
                        } else {
                            (ay.start(row), ay.start(row) + ay.len(row))
                        };
                        runs[p].peers.push((q, span));
                        runs[q].peers.push((p, span));
                    }
                }
            }
        }
        i = j;
    }
    // The pins: on the lowest run that covers the cell of the pin, else on the nearest run.
    let mut loose: Vec<(usize, i64)> = Vec::new();
    for &(x, y) in at {
        let (col, row) = (ax.at(x), ay.at(y));
        let best = (0..runs.len())
            .filter(|&k| covers(&runs[k], col, row))
            .min_by_key(|&k| runs[k].layer)
            .or_else(|| {
                (0..runs.len()).min_by_key(|&k| {
                    let w = &runs[k];
                    let (c0, c1) = w.cells;
                    let (cx, cy) = if w.horizontal {
                        (col.clamp(c0, c1), w.line)
                    } else {
                        (w.line, row.clamp(c0, c1))
                    };
                    cx.abs_diff(col) + cy.abs_diff(row)
                })
            });
        if let Some(k) = best {
            let w = &mut runs[k];
            let (along, across) = if w.horizontal { (x, y) } else { (y, x) };
            // A pin off the cells of its run joins at the nearest end.
            let (lo_cell, hi_cell) = w.cells;
            let (axis, lo, hi) = if w.horizontal {
                (ax, lo_cell, hi_cell)
            } else {
                (ay, lo_cell, hi_cell)
            };
            let (s0, s1) = (axis.start(lo), axis.start(hi) + axis.len(hi));
            let clamped = along.clamp(s0, s1);
            loose.push((k, (along - clamped).abs()));
            w.pins.push((clamped, across));
        }
    }
    // The runs that a stack joins in one direction share their coordinate across: a group.
    let mut rep: Vec<usize> = (0..runs.len()).collect();
    loop {
        let mut changed = false;
        for k in 0..runs.len() {
            for &(q, _) in &runs[k].peers {
                let m = rep[k].min(rep[q]);
                if rep[k] != m || rep[q] != m {
                    rep[k] = m;
                    rep[q] = m;
                    changed = true;
                }
            }
        }
        if !changed {
            break;
        }
    }
    let members_of = |g: usize| -> Vec<usize> { (0..rep.len()).filter(|&k| rep[k] == g).collect() };
    // The coordinates across the runs: the median of the pins, then swept.
    for g in (0..runs.len()).filter(|&k| rep[k] == k) {
        let m = members_of(g);
        let mut v: Vec<i64> = m
            .iter()
            .flat_map(|&k| runs[k].pins.iter().map(|p| p.1))
            .collect();
        if let Some(c) = median(&mut v) {
            let c = c.clamp(runs[g].span.0, runs[g].span.1);
            for &k in &m {
                runs[k].across = c;
            }
        }
    }
    for _ in 0..SWEEPS {
        for g in (0..runs.len()).filter(|&k| rep[k] == k) {
            let m = members_of(g);
            let (s0, s1) = runs[g].span;
            let mut cands: Vec<i64> = vec![s0, s1];
            // The intervals the joined runs span without this group, and the pins.
            let mut intervals: Vec<(i64, i64)> = Vec::new();
            let mut joined: Vec<usize> = m
                .iter()
                .flat_map(|&k| runs[k].joins.iter().copied())
                .collect();
            joined.sort_unstable();
            joined.dedup();
            for &j in &joined {
                let gm = members_of(rep[j]);
                let mut pts: Vec<i64> = gm
                    .iter()
                    .flat_map(|&q| runs[q].pins.iter().map(|p| p.0))
                    .collect();
                for &q in &gm {
                    for &o in &runs[q].joins {
                        if rep[o] != g {
                            pts.push(runs[o].across);
                        }
                    }
                }
                if let (Some(&lo), Some(&hi)) = (pts.iter().min(), pts.iter().max()) {
                    intervals.push((lo, hi));
                    cands.push(lo);
                    cands.push(hi);
                }
            }
            let pins: Vec<i64> = m
                .iter()
                .flat_map(|&k| runs[k].pins.iter().map(|p| p.1))
                .collect();
            cands.extend(pins.iter().copied());
            for c in &mut cands {
                *c = (*c).clamp(s0, s1);
            }
            cands.sort_unstable();
            cands.dedup();
            let best = if cands.len() > MAX_CANDIDATES {
                median(&mut cands.clone()).unwrap_or(runs[g].across)
            } else {
                let cost = |c: i64| -> i64 {
                    let mut total: i64 = intervals
                        .iter()
                        .map(|&(lo, hi)| (c - hi).max(0) + (lo - c).max(0))
                        .sum();
                    total += pins.iter().map(|p| (p - c).abs()).sum::<i64>();
                    total
                };
                cands
                    .iter()
                    .map(|&c| (cost(c), c))
                    .min()
                    .map_or(runs[g].across, |x| x.1)
            };
            for &k in &m {
                runs[k].across = best;
            }
        }
    }
    // The point along two runs of one direction where their stack joins them.
    let ex = |runs: &[Run], k: usize| -> Option<(i64, i64)> {
        let mut pts: Vec<i64> = runs[k].pins.iter().map(|p| p.0).collect();
        pts.extend(runs[k].joins.iter().map(|&j| runs[j].across));
        Some((*pts.iter().min()?, *pts.iter().max()?))
    };
    let junction = |runs: &[Run], k: usize, q: usize, span: (i64, i64)| -> i64 {
        let target = match (ex(runs, k), ex(runs, q)) {
            (Some(a), Some(b)) => {
                if a.1 <= b.0 {
                    i64::midpoint(a.1, b.0)
                } else if b.1 <= a.0 {
                    i64::midpoint(b.1, a.0)
                } else {
                    let mut v = [a.0, a.1, b.0, b.1];
                    v.sort_unstable();
                    i64::midpoint(v[1], v[2])
                }
            }
            (Some(a), None) | (None, Some(a)) => i64::midpoint(a.0, a.1),
            (None, None) => i64::midpoint(span.0, span.1),
        };
        target.clamp(span.0, span.1)
    };
    // The vias: a stack for every pair of runs a stack joins and for every pin.
    for k in 0..runs.len() {
        for &q in runs[k]
            .joins
            .iter()
            .chain(runs[k].peers.iter().map(|p| &p.0))
        {
            if k < q {
                rc.r_kohm += stack(field, runs[k].layer, runs[q].layer);
                let (h, v) = if runs[k].horizontal { (k, q) } else { (q, k) };
                let at = if runs[k].horizontal == runs[q].horizontal {
                    (runs[k].across, runs[k].span.0)
                } else {
                    (runs[v].across, runs[h].across)
                };
                pads(rc, grid, field, (runs[k].layer, runs[q].layer), at);
            }
        }
        for p in &runs[k].pins {
            rc.r_kohm += pin_stack(field, runs[k].layer);
            let (x, y) = if runs[k].horizontal {
                (p.0, p.1)
            } else {
                (p.1, p.0)
            };
            // The pad on the first layer of the route, where the stack lands, and the layers
            // between it and the run.
            if runs[k].layer > 0 {
                let tile = grid.tiles().index(ax.at(x), ay.at(y));
                add(rc, field, 0, tile, field.layers()[0].width_um);
            }
            pads(rc, grid, field, (0, runs[k].layer), (x, y));
        }
    }
    // The length and the price of every run.
    for k in 0..runs.len() {
        let mut pts: Vec<i64> = runs[k].pins.iter().map(|p| p.0).collect();
        for &j in &runs[k].joins {
            pts.push(runs[j].across);
        }
        for &(q, span) in &runs[k].peers {
            pts.push(junction(&runs, k, q, span));
        }
        let (Some(&lo), Some(&hi)) = (pts.iter().min(), pts.iter().max()) else {
            continue;
        };
        let w = &runs[k];
        add_segment(rc, grid, field, w.layer, w.horizontal, w.across, (lo, hi));
        // The stubs of its pins.
        for p in &w.pins {
            let stub = (p.1 - w.across).abs();
            if stub > 0 {
                let (x, y) = if w.horizontal { (p.0, p.1) } else { (p.1, p.0) };
                let tile = grid.tiles().index(ax.at(x), ay.at(y));
                #[allow(clippy::cast_precision_loss, reason = "a length in DBU")]
                add(rc, field, 0, tile, stub as f64 / 1000.0);
            }
        }
    }
    for (k, extra) in loose {
        if extra > 0 {
            let w = &runs[k];
            let (x, y) = if w.horizontal {
                (w.pins[0].0, w.across)
            } else {
                (w.across, w.pins[0].0)
            };
            let tile = grid.tiles().index(ax.at(x), ay.at(y));
            #[allow(clippy::cast_precision_loss, reason = "a length in DBU")]
            add(rc, field, 0, tile, extra as f64 / 1000.0);
        }
    }
}
