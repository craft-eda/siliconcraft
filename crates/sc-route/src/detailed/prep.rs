//! What runs before the clips: the guide of each net, patched, and the reach of a clip edge.
//!
//! A net's guide (the wires, vias and pin `GCell`s of its global route) gets an L of guide from
//! each terminal off it to the nearest `GCell` of the net. The guides are made per net, in
//! parallel, and read by the clips of the repair.

#![allow(
    clippy::many_single_char_names,
    clippy::items_after_statements,
    clippy::similar_names,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_possible_wrap,
    reason = "the notation of the graph: layers, lines, coordinates, states; GCell indexes are 16 bits, ranges below 2^31"
)]

use sc_core::geom::Point;

use super::graph::Kit;
use super::{DetailedNet, GWire};

/// The guide of a net after patching.
#[derive(Clone, Debug, Default)]
pub(crate) struct NetGuide {
    /// The wires, merged per layer and line.
    pub wires: Vec<GWire>,
    /// Cells per layer: layer, column, row. Sorted, no repeats.
    pub cells: Vec<(u8, u16, u16)>,
    /// The `GCell` of each terminal.
    pub term_cell: Vec<(u16, u16)>,
    /// The mean of the terminals.
    pub wish: Point,
}

pub(crate) fn cell_of(bounds: &[i32], v: i32) -> u16 {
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
pub(crate) fn guide_of(kit: &Kit<'_>, net: &DetailedNet) -> NetGuide {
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
    NetGuide {
        wires: merged,
        cells,
        term_cell,
        wish: Point {
            x: sum(|p| p.x),
            y: sum(|p| p.y),
        },
    }
}

/// The least distance between two clips of one colour. A clip writes metal up to the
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
