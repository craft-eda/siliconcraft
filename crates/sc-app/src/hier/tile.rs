//! The hierarchy colour layer of the tile pyramid, made on request for a served view.
//!
//! A tile has the macros and the cells that meet it with the class of their hierarchy (`classes` of
//! [`super::colour::ColourState`]: the hue, with a bit for the selected hierarchies and one for the
//! cells outside a selection), as rectangles, or as the bins of a raster of [`BINS`] by [`BINS`]: a
//! bin takes the class that covers most of it (the uncoloured cells compete, so a bin that is mostly
//! uncoloured stays empty) and the share of the bin that class covers. Macros are always
//! rectangles. The group is named `hier-<digest>` after the state it draws, so a tile never stands
//! for two contents.
//!
//! Cost. A tile of a far level (up to [`super::cover::BASE_Z`], at least two levels above the finest)
//! is made from the coverage pyramid of the index (`super::cover`): its bins times the nodes in each,
//! resolved through `classes`, with no cell read; the pyramid is built once per view, and a change of
//! colour or of selection changes only `classes`, one pass over the nodes per state. A tile of a
//! finer level holds few cells: its cells come from the item grid, as rectangles up to
//! [`VECTOR_MAX`] and as bins of their own accumulation above. Memory per request: the 256 by 256
//! bins of the tile, and in the cell path its candidates and the planes of the classes in it.

#![allow(
    clippy::many_single_char_names,
    clippy::cast_possible_wrap,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_precision_loss,
    reason = "short names of bins and rectangles; bins are below 256 and coordinates are checked against the tile"
)]

use sc_api::diag::Diagnostic;
use sc_tiles::hier::{HBin, HCell, HUE_MASK, HierTile, MACRO, MAX_FEATURES, SELECTED, encode};
use sc_tiles::{TileId, World};

use super::cover::{Cover, TILE_BINS};
use super::index::HierIndex;
use crate::codes::INSPECT_INVALID;

/// Tiles of the cell path with more cells than this are drawn as bins.
pub const VECTOR_MAX: usize = 24_000;
/// Bins along one edge of a tile.
pub const BINS: usize = TILE_BINS as usize;
/// The classes: the hue (0 to 12) and the selected and dimmed bits.
const CLASSES: usize = 64;

fn meets(r: [i32; 4], b: [i64; 4]) -> bool {
    i64::from(r[0]) < b[2]
        && i64::from(r[2]) > b[0]
        && i64::from(r[1]) < b[3]
        && i64::from(r[3]) > b[1]
}

/// Whether a cell of `class` is drawn as a rectangle: it has a hue or is selected.
fn drawn(class: u8) -> bool {
    class & (HUE_MASK | SELECTED) != 0
}

/// The class a bin takes from the areas in it, by the key of a class: none when the largest is
/// uncoloured and not selected. Ties go to the lower class.
fn owner(acc: &[u64; CLASSES], touched: &[u8]) -> Option<(u8, u64)> {
    let mut best: Option<(u8, u64)> = None;
    for &k in touched {
        let a = acc[usize::from(k)];
        if best.is_none_or(|(bk, ba)| a > ba || (a == ba && k < bk)) {
            best = Some((k, a));
        }
    }
    best.filter(|(k, _)| drawn(*k))
}

/// The tile `id` of the state with `classes`: the compressed blob, or none when nothing meets it.
///
/// # Errors
/// The error of the parallel map, or of the compressor.
pub fn tile(
    h: &HierIndex,
    classes: &[u8],
    world: &World,
    id: TileId,
) -> Result<Option<Vec<u8>>, Diagnostic> {
    tile_with(h, classes, world, id, VECTOR_MAX)
}

/// Whether the tile of level `z` is made from the coverage pyramid: a far level, two or more levels
/// above the finest.
#[must_use]
pub fn is_far(world: &World, z: u8) -> bool {
    Cover::serves(z) && u16::from(z) + 2 <= u16::from(world.zmax)
}

/// [`tile`] with the most cells of a tile of the cell path that stay rectangles.
///
/// # Errors
/// The error of the parallel map, or of the compressor.
#[allow(
    clippy::too_many_lines,
    reason = "the far path and the cell path of one tile, in order"
)]
pub fn tile_with(
    h: &HierIndex,
    classes: &[u8],
    world: &World,
    id: TileId,
    vector_max: usize,
) -> Result<Option<Vec<u8>>, Diagnostic> {
    let b = id.bounds(world);
    let mut out = HierTile {
        id: Some(id),
        ..HierTile::default()
    };
    let side = b[2] - b[0];
    let bin = (side as f64 / BINS as f64).max(1.0);
    let cells = h.cells();
    let far = if is_far(world, id.z) {
        h.cover(world)?
    } else {
        None
    };
    if let Some(cover) = far {
        out.bin = bin as u32;
        let bin_area = (side / BINS as i64).max(1).pow(2) as u64;
        let mut acc = [0u64; CLASSES];
        let mut touched: Vec<u8> = Vec::new();
        let mut last: Option<(u32, u32)> = None;
        let flush = |acc: &mut [u64; CLASSES],
                     touched: &mut Vec<u8>,
                     at: Option<(u32, u32)>,
                     out: &mut HierTile| {
            if let (Some((col, row)), Some((k, a))) = (at, owner(acc, touched)) {
                let share = (a.min(bin_area) as f64 / bin_area as f64 * 255.0).ceil() as u8;
                out.bins.push(HBin {
                    at: [col as i32, row as i32],
                    class: k,
                    cover: share.max(1),
                });
            }
            for &k in touched.iter() {
                acc[usize::from(k)] = 0;
            }
            touched.clear();
        };
        cover.tile_bins(id, |col, row, entries| {
            if last != Some((col, row)) {
                flush(&mut acc, &mut touched, last, &mut out);
                last = Some((col, row));
            }
            for &(node, area) in entries {
                let k = classes[node as usize] & 0x3f;
                if acc[usize::from(k)] == 0 {
                    touched.push(k);
                }
                acc[usize::from(k)] += area;
            }
        });
        flush(&mut acc, &mut touched, last, &mut out);
        for &m in h.macros() {
            let c = &cells[m as usize];
            let class = classes[c.node as usize];
            if drawn(class) && meets(c.rect, b) {
                out.cells.push(HCell {
                    class: class | MACRO,
                    rect: c.rect,
                });
            }
        }
    } else {
        let cands = h.candidates(b)?;
        let inside: Vec<u32> = cands
            .into_iter()
            .filter(|&c| meets(cells[c as usize].rect, b))
            .collect();
        if inside.len() <= vector_max {
            for &c in &inside {
                let cell = &cells[c as usize];
                let class = classes[cell.node as usize];
                if drawn(class) {
                    out.cells.push(HCell {
                        class: class | if cell.is_macro { MACRO } else { 0 },
                        rect: cell.rect,
                    });
                }
            }
        } else {
            out.bin = bin as u32;
            // One plane of areas for each class that is in the tile.
            let mut keys: Vec<u8> = inside
                .iter()
                .map(|&c| classes[cells[c as usize].node as usize] & 0x3f)
                .collect();
            keys.sort_unstable();
            keys.dedup();
            let plane = |k: u8| keys.iter().position(|x| *x == k).unwrap_or(0);
            let mut cover = vec![0f32; keys.len() * BINS * BINS];
            for &c in &inside {
                let cell = &cells[c as usize];
                let class = classes[cell.node as usize];
                if cell.is_macro {
                    if drawn(class) {
                        out.cells.push(HCell {
                            class: class | MACRO,
                            rect: cell.rect,
                        });
                    }
                    continue;
                }
                let base = plane(class & 0x3f) * BINS * BINS;
                let r = cell.rect;
                let (x0, x1) = (
                    ((f64::from(r[0]) - b[0] as f64) / bin).max(0.0),
                    ((f64::from(r[2]) - b[0] as f64) / bin).min(BINS as f64),
                );
                let (y0, y1) = (
                    ((f64::from(r[1]) - b[1] as f64) / bin).max(0.0),
                    ((f64::from(r[3]) - b[1] as f64) / bin).min(BINS as f64),
                );
                for by in y0.floor() as usize..(y1.ceil() as usize).min(BINS) {
                    let ov_y = (y1.min(by as f64 + 1.0) - y0.max(by as f64)).max(0.0);
                    for bx in x0.floor() as usize..(x1.ceil() as usize).min(BINS) {
                        let ov_x = (x1.min(bx as f64 + 1.0) - x0.max(bx as f64)).max(0.0);
                        cover[base + by * BINS + bx] += (ov_x * ov_y) as f32;
                    }
                }
            }
            for row in 0..BINS {
                for col in 0..BINS {
                    let at = row * BINS + col;
                    let mut best: Option<(u8, f32)> = None;
                    for (pi, &k) in keys.iter().enumerate() {
                        let v = cover[pi * BINS * BINS + at];
                        if v > 0.0 && best.is_none_or(|(_, bv)| v > bv) {
                            best = Some((k, v));
                        }
                    }
                    if let Some((k, v)) = best.filter(|(k, _)| drawn(*k)) {
                        out.bins.push(HBin {
                            at: [col as i32, row as i32],
                            class: k,
                            cover: ((v.min(1.0) * 255.0).ceil() as u8).max(1),
                        });
                    }
                }
            }
        }
    }
    out.cells.sort_by_key(|c| (c.rect[1], c.rect[0], c.class));
    out.cells.truncate(MAX_FEATURES);
    if out.cells.is_empty() && out.bins.is_empty() {
        return Ok(None);
    }
    encode(&out).map(Some).map_err(|e| {
        Diagnostic::new(
            INSPECT_INVALID,
            format!("the hierarchy tile could not be compressed: {e}"),
        )
    })
}
