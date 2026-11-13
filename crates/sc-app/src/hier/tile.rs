//! The hierarchy colour layer of the tile pyramid, made on request for a served view.
//!
//! A tile has the macros and the cells that meet it with the class of their hierarchy (`classes`
//! of [`super::colour::ColourState`]), as rectangles while the tile holds at most [`VECTOR_MAX`]
//! cells, else as the bins of a raster of [`BINS`] by [`BINS`]: a bin takes the class that covers
//! most of it (the uncoloured cells compete too, so a bin that is mostly uncoloured stays empty)
//! and the share of the bin that class covers. Macros are always rectangles. The group is named
//! `hier-<digest>` after the state it draws, so a tile never stands for two contents.
//!
//! Cost. The cells of a tile come from the grid of the index, so a tile costs the cells it holds
//! and no more; the classes are one pass over the nodes per state (`ColourState::classes`, cached by
//! the server per digest). The bins of one tile are filled in one serial pass over its cells: the
//! work is a few operations per cell, a tile at the top level holds every cell and takes a few
//! milliseconds per 100 000 cells, and the client asks many tiles at once, each on a thread of
//! its own. Memory per request: the candidates of the tile and, in raster mode, [`PLANES`] planes
//! of [`BINS`] squared floats (under 4 MB).

#![allow(
    clippy::many_single_char_names,
    clippy::cast_possible_wrap,
    reason = "the short names of bins and rectangles; bins are below 256"
)]

use sc_api::diag::Diagnostic;
use sc_tiles::hier::{HBin, HCell, HierTile, MACRO, MAX_CLASS, MAX_FEATURES, encode};
use sc_tiles::{TileId, World};

use super::index::HierIndex;

/// Tiles with more cells than this are drawn as bins.
pub const VECTOR_MAX: usize = 24_000;
/// Bins along one edge of a tile.
pub const BINS: usize = 256;
/// Classes that compete for a bin: uncoloured and 1 to the last.
const PLANES: usize = MAX_CLASS as usize + 1;

fn meets(r: [i32; 4], b: [i64; 4]) -> bool {
    i64::from(r[0]) < b[2]
        && i64::from(r[2]) > b[0]
        && i64::from(r[1]) < b[3]
        && i64::from(r[3]) > b[1]
}

/// The tile `id` of the state with `classes`: the compressed blob, or none when nothing meets it.
///
/// # Errors
/// The error of the parallel map of the grid.
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_precision_loss,
    reason = "bins are below 256 and coordinates are checked against the tile"
)]
pub fn tile(
    h: &HierIndex,
    classes: &[u8],
    world: &World,
    id: TileId,
) -> Result<Option<Vec<u8>>, Diagnostic> {
    tile_with(h, classes, world, id, VECTOR_MAX)
}

/// [`tile`] with the most cells of a tile that stay rectangles.
///
/// # Errors
/// The error of the parallel map of the grid.
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_precision_loss,
    reason = "bins are below 256 and coordinates are checked against the tile"
)]
pub fn tile_with(
    h: &HierIndex,
    classes: &[u8],
    world: &World,
    id: TileId,
    vector_max: usize,
) -> Result<Option<Vec<u8>>, Diagnostic> {
    let b = id.bounds(world);
    let cands = h.candidates(b)?;
    let cells = h.cells();
    let inside: Vec<u32> = cands
        .into_iter()
        .filter(|&c| meets(cells[c as usize].rect, b))
        .collect();
    let mut out = HierTile {
        id: Some(id),
        ..HierTile::default()
    };
    let class_of = |c: u32| classes[cells[c as usize].node as usize];
    if inside.len() <= vector_max {
        for &c in &inside {
            let cell = &cells[c as usize];
            let class = classes[cell.node as usize];
            if class != 0 {
                out.cells.push(HCell {
                    class: class | if cell.is_macro { MACRO } else { 0 },
                    rect: cell.rect,
                });
            }
        }
    } else {
        let side = (b[2] - b[0]) as f64;
        let bin = (side / BINS as f64).max(1.0);
        out.bin = bin as u32;
        let mut cover = vec![0f32; PLANES * BINS * BINS];
        for &c in &inside {
            let cell = &cells[c as usize];
            let class = class_of(c);
            if cell.is_macro {
                if class != 0 {
                    out.cells.push(HCell {
                        class: class | MACRO,
                        rect: cell.rect,
                    });
                }
                continue;
            }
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
                    cover[usize::from(class) * BINS * BINS + by * BINS + bx] +=
                        (ov_x * ov_y) as f32;
                }
            }
        }
        for bx in 0..BINS {
            for by in 0..BINS {
                let at = by * BINS + bx;
                let (mut best, mut best_c) = (0usize, 0f32);
                for k in 0..PLANES {
                    let v = cover[k * BINS * BINS + at];
                    if v > best_c {
                        best = k;
                        best_c = v;
                    }
                }
                if best != 0 {
                    let share = (best_c.min(1.0) * 255.0).ceil() as u8;
                    out.bins.push(HBin {
                        at: [bx as i32, by as i32],
                        class: best as u8,
                        cover: share.max(1),
                    });
                }
            }
        }
    }
    out.cells.sort_by_key(|c| (c.rect[1], c.rect[0], c.class));
    out.cells.truncate(MAX_FEATURES);
    if out.cells.is_empty() && out.bins.is_empty() {
        return Ok(None);
    }
    Ok(Some(encode(&out)))
}
