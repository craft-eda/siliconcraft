//! The table of the repair: one row per iteration, as the detailed router of the reference flow
//! has it.
//!
//! The rows are copied from the implementation of `TritonRoute` in `OpenROAD` at the pinned
//! commit (`src/drt/src/dr/FlexDR.cpp`, `strategy`; `docs/references.toml` key
//! `openroad-drt-dr`). The scheme of clips with moving offsets, a limit of reroutes per net and
//! the rip-up of the nets near a violation is published in Kahng, Wang and Xu, IEEE TCAD 2021
//! (`tritonroute21`); the queue with kept reroutes and the decay of the marker costs in Kahng,
//! Wang and Xu, IEEE TCAD 2022, Alg. 11 and 12 (`tritonroutewxl22`). The costs are the
//! multiples of the shape cost (8) and the marker cost (32) that the implementation takes by
//! default.
//!
//! Row 0 is the first pass of `route.detailed`: the repair runs it from nothing (`initdr.rs`).
//! Iteration `k` of the repair reads row `k`.

use craft_core::geom::Rect;

/// Which nets of a clip the iteration rips up first.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RipUp {
    /// The nets that own a violation of the clip, from the metal they have now.
    Drc,
    /// The nets with a shape on the layer of a violation within two widths of it, from nothing.
    NearDrc,
    /// Every net of the clip, from nothing.
    All,
}

impl RipUp {
    /// The name of the mode, as the report spells it.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::Drc => "drc",
            Self::NearDrc => "neardrc",
            Self::All => "all",
        }
    }
}

/// One row of the table.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Row {
    /// The side of a clip in `GCell`s.
    pub size: u32,
    /// The offset of the grid of clips: its first clip starts this many `GCell`s from the die
    /// edge (0 or below, so the first clip is cut by the edge).
    pub offset: i32,
    /// The most times a net is routed in a clip.
    pub maze_end_iter: u32,
    /// The cost of a conflict with the metal of a net (`workerDRCCost`).
    pub drc_cost: u32,
    /// The cost of a marker (`workerMarkerCost`).
    pub marker_cost: u32,
    /// The cost of a conflict with a shape that is no net (`workerFixedShapeCost`).
    pub fixed_cost: u32,
    /// The factor the marker costs of a clip take after every reroute (`workerMarkerDecay`).
    pub decay: f64,
    /// The nets that start the queue.
    pub mode: RipUp,
    /// The search keeps to the guides (`followGuide`: the last column of the table, true in rows 0
    /// to 2).
    pub follow_guide: bool,
}

/// The cost of a conflict in the table, in the unit the implementation takes by default
/// (`ROUTESHAPECOST`).
pub const SHAPE_COST: u32 = 8;
/// The cost of a marker in the table (`MARKERCOST`).
pub const MARKER_COST: u32 = 32;
/// The rows of the table: the first pass and the iterations of the repair.
pub const ROWS: usize = 65;
/// The distance a marker may lie from a clip and still count for it, in DBU (`DRCSAFEDIST`).
pub const DRC_SAFE_DIST: i32 = 500;

const S: u32 = SHAPE_COST;
const M: u32 = MARKER_COST;

#[allow(
    clippy::too_many_arguments,
    reason = "one argument per column of the table of the reference"
)]
const fn row(
    size: u32,
    offset: i32,
    maze_end_iter: u32,
    drc_cost: u32,
    marker_cost: u32,
    fixed_cost: u32,
    decay: f64,
    mode: RipUp,
) -> Row {
    Row {
        size,
        offset,
        maze_end_iter,
        drc_cost,
        marker_cost,
        fixed_cost,
        decay,
        mode,
        follow_guide: false,
    }
}

/// The row `r` with the search keeping to the guides.
const fn guided(r: Row) -> Row {
    Row {
        follow_guide: true,
        ..r
    }
}

use RipUp::{All, Drc, NearDrc};

/// The table, rows 0 to 64: size, offset, reroutes per net, the three costs, the decay, the mode.
pub static TABLE: [Row; ROWS] = [
    guided(row(7, 0, 3, S, 0, S, 0.950, All)),           // 0
    guided(row(7, -2, 3, S, S, S, 0.950, All)),          // 1
    guided(row(7, -5, 3, S, S, S, 0.950, All)),          // 2
    row(7, 0, 8, S, M, 2 * S, 0.950, Drc),               // 3
    row(7, -1, 8, S, M, 2 * S, 0.950, Drc),              // 4
    row(7, -2, 8, S, M, 2 * S, 0.950, Drc),              // 5
    row(7, -3, 8, S, M, 2 * S, 0.950, Drc),              // 6
    row(7, -4, 8, S, M, 2 * S, 0.950, Drc),              // 7
    row(7, -5, 8, S, M, 2 * S, 0.950, Drc),              // 8
    row(7, -6, 8, S, M, 2 * S, 0.950, Drc),              // 9
    row(7, 0, 8, 2 * S, M, 3 * S, 0.950, Drc),           // 10
    row(7, -1, 8, 2 * S, M, 3 * S, 0.950, Drc),          // 11
    row(7, -2, 8, 2 * S, M, 3 * S, 0.950, Drc),          // 12
    row(7, -3, 8, 2 * S, M, 3 * S, 0.950, Drc),          // 13
    row(7, -4, 8, 2 * S, M, 3 * S, 0.950, Drc),          // 14
    row(7, -5, 8, 2 * S, M, 4 * S, 0.950, Drc),          // 15
    row(7, -6, 8, 2 * S, M, 4 * S, 0.950, Drc),          // 16
    row(7, -3, 8, S, M, 4 * S, 0.950, All),              // 17
    row(7, 0, 8, 4 * S, M, 4 * S, 0.950, Drc),           // 18
    row(7, -1, 8, 4 * S, M, 4 * S, 0.950, Drc),          // 19
    row(7, -2, 8, 4 * S, M, 10 * S, 0.950, Drc),         // 20
    row(7, -3, 8, 4 * S, M, 10 * S, 0.950, Drc),         // 21
    row(7, -4, 8, 4 * S, M, 10 * S, 0.950, Drc),         // 22
    row(7, -5, 8, S, M, 10 * S, 0.950, NearDrc),         // 23
    row(7, -6, 8, 4 * S, M, 10 * S, 0.950, Drc),         // 24
    row(5, -2, 8, S, M, 10 * S, 0.950, All),             // 25
    row(7, 0, 8, 8 * S, 2 * M, 10 * S, 0.950, Drc),      // 26
    row(7, -1, 8, 8 * S, 2 * M, 10 * S, 0.950, Drc),     // 27
    row(7, -2, 8, 8 * S, 2 * M, 10 * S, 0.950, Drc),     // 28
    row(7, -3, 8, 8 * S, 2 * M, 10 * S, 0.950, Drc),     // 29
    row(7, -4, 8, S, M, 50 * S, 0.950, NearDrc),         // 30
    row(7, -5, 8, 8 * S, 2 * M, 50 * S, 0.950, Drc),     // 31
    row(7, -6, 8, 8 * S, 2 * M, 50 * S, 0.950, Drc),     // 32
    row(3, -1, 8, S, M, 50 * S, 0.950, All),             // 33
    row(7, 0, 8, 16 * S, 4 * M, 50 * S, 0.950, Drc),     // 34
    row(7, -1, 8, 16 * S, 4 * M, 50 * S, 0.950, Drc),    // 35
    row(7, -2, 8, 16 * S, 4 * M, 50 * S, 0.950, Drc),    // 36
    row(7, -3, 8, S, M, 50 * S, 0.950, NearDrc),         // 37
    row(7, -4, 8, 16 * S, 4 * M, 50 * S, 0.950, Drc),    // 38
    row(7, -5, 8, 16 * S, 4 * M, 50 * S, 0.950, Drc),    // 39
    row(7, -6, 8, 16 * S, 4 * M, 100 * S, 0.990, Drc),   // 40
    row(3, -2, 8, S, M, 100 * S, 0.990, All),            // 41
    row(7, 0, 16, 16 * S, 4 * M, 100 * S, 0.990, Drc),   // 42
    row(7, -1, 16, 16 * S, 4 * M, 100 * S, 0.990, Drc),  // 43
    row(7, -2, 16, S, M, 100 * S, 0.990, NearDrc),       // 44
    row(7, -3, 16, 16 * S, 4 * M, 100 * S, 0.990, Drc),  // 45
    row(7, -4, 16, 16 * S, 4 * M, 100 * S, 0.990, Drc),  // 46
    row(7, -5, 16, 16 * S, 4 * M, 100 * S, 0.990, Drc),  // 47
    row(7, -6, 16, 16 * S, 4 * M, 100 * S, 0.990, Drc),  // 48
    row(3, 0, 8, S, M, 100 * S, 0.990, All),             // 49
    row(7, 0, 32, 32 * S, 8 * M, 100 * S, 0.999, Drc),   // 50
    row(7, -1, 32, S, M, 100 * S, 0.999, NearDrc),       // 51
    row(7, -2, 32, 32 * S, 8 * M, 100 * S, 0.999, Drc),  // 52
    row(7, -3, 32, 32 * S, 8 * M, 100 * S, 0.999, Drc),  // 53
    row(7, -4, 32, 32 * S, 8 * M, 100 * S, 0.999, Drc),  // 54
    row(7, -5, 32, 32 * S, 8 * M, 100 * S, 0.999, Drc),  // 55
    row(7, -6, 32, 32 * S, 8 * M, 100 * S, 0.999, Drc),  // 56
    row(3, -1, 8, S, M, 100 * S, 0.999, All),            // 57
    row(7, 0, 64, S, M, 100 * S, 0.999, NearDrc),        // 58
    row(7, -1, 64, 64 * S, 16 * M, 100 * S, 0.999, Drc), // 59
    row(7, -2, 64, 64 * S, 16 * M, 100 * S, 0.999, Drc), // 60
    row(7, -3, 64, 64 * S, 16 * M, 100 * S, 0.999, Drc), // 61
    row(7, -4, 64, 64 * S, 16 * M, 100 * S, 0.999, Drc), // 62
    row(7, -5, 64, 64 * S, 16 * M, 100 * S, 0.999, Drc), // 63
    row(7, -6, 64, 64 * S, 16 * M, 100 * S, 0.999, Drc), // 64
];

/// The row of iteration `k`, `None` after the last row.
#[must_use]
pub fn row_of(k: u32) -> Option<&'static Row> {
    TABLE.get(k as usize)
}

/// The clips of a row over a grid of `nx` by `ny` `GCell`s: the first and last column and row
/// of each, in the order of the reference (columns outer, rows inner). The grid starts at
/// `offset` and steps by `size`, so the first clip is cut by the die edge and a clip past the
/// edge is cut by it too; every `GCell` is in one clip.
#[must_use]
pub fn clips(row: &Row, nx: usize, ny: usize) -> Vec<((usize, usize), (usize, usize))> {
    let size = i64::from(row.size.max(1));
    let span = |i: i64, n: usize| {
        let lo = usize::try_from(i.max(0)).unwrap_or(0);
        let hi = usize::try_from(i + size - 1).unwrap_or(0).min(n - 1);
        (lo, hi)
    };
    let mut out = Vec::new();
    if nx == 0 || ny == 0 {
        return out;
    }
    let step = |n: usize| {
        let mut v = Vec::new();
        let mut i = i64::from(row.offset);
        while i < i64::try_from(n).unwrap_or(i64::MAX) {
            v.push(span(i, n));
            i += size;
        }
        v
    };
    let (cols, rows) = (step(nx), step(ny));
    for &(x0, x1) in &cols {
        for &(y0, y1) in &rows {
            out.push(((x0, y0), (x1, y1)));
        }
    }
    out
}

/// Whether the rectangle `marker` lies within [`DRC_SAFE_DIST`] of the rectangle `clip` (edges
/// touching count).
#[must_use]
pub fn near(clip: Rect, marker: Rect) -> bool {
    let c = Rect {
        lo: craft_core::geom::Point {
            x: clip.lo.x - DRC_SAFE_DIST,
            y: clip.lo.y - DRC_SAFE_DIST,
        },
        hi: craft_core::geom::Point {
            x: clip.hi.x + DRC_SAFE_DIST,
            y: clip.hi.y + DRC_SAFE_DIST,
        },
    };
    c.lo.x <= marker.hi.x && marker.lo.x <= c.hi.x && c.lo.y <= marker.hi.y && marker.lo.y <= c.hi.y
}

/// Whether a clip of `row` that holds `init` violations before and `after` them is written
/// back: no worse in the modes that start from the metal and the nets near a violation, at most
/// five times as many in the mode that rips every net.
#[must_use]
pub fn written_back(row: &Row, after: usize, init: usize) -> bool {
    match row.mode {
        RipUp::Drc | RipUp::NearDrc => after <= init,
        RipUp::All => after <= 5 * init,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use craft_core::geom::Point;

    #[test]
    fn the_table_has_a_row_per_iteration_and_none_after() {
        assert_eq!(TABLE.len(), 65);
        assert!(row_of(64).is_some());
        assert!(row_of(65).is_none());
    }

    #[test]
    fn rows_hold_the_values_of_the_reference_at_the_places_that_differ() {
        // First pass and the two rows after it.
        assert_eq!(
            (TABLE[0].mode, TABLE[0].marker_cost, TABLE[0].maze_end_iter),
            (RipUp::All, 0, 3)
        );
        assert_eq!((TABLE[1].offset, TABLE[1].marker_cost), (-2, 8));
        assert_eq!((TABLE[2].offset, TABLE[2].mode), (-5, RipUp::All));
        // The first row of the second block of costs.
        let r = TABLE[10];
        assert_eq!((r.drc_cost, r.marker_cost, r.fixed_cost), (16, 32, 24));
        // The last row.
        let r = TABLE[64];
        assert_eq!(
            (
                r.offset,
                r.maze_end_iter,
                r.drc_cost,
                r.marker_cost,
                r.fixed_cost
            ),
            (-6, 64, 512, 512, 800)
        );
        assert!((r.decay - 0.999).abs() < 1e-12);
        // A row of the third block of decays.
        assert!((TABLE[40].decay - 0.99).abs() < 1e-12);
        assert!((TABLE[39].decay - 0.95).abs() < 1e-12);
    }

    #[test]
    fn the_mode_of_each_row_follows_the_table() {
        let mode = |k: usize| TABLE[k].mode;
        for k in [0, 1, 2, 17, 25, 33, 41, 49, 57] {
            assert_eq!(mode(k), RipUp::All, "{k}");
        }
        for k in [23, 30, 37, 44, 51, 58] {
            assert_eq!(mode(k), RipUp::NearDrc, "{k}");
        }
        let others =
            (3..65).filter(|k| ![17, 23, 25, 30, 33, 37, 41, 44, 49, 51, 57, 58].contains(k));
        for k in others {
            assert_eq!(mode(k), RipUp::Drc, "{k}");
        }
        // The size of a clip is 7 but in the rows that rip everything after the first pass.
        let small: Vec<usize> = (0..65).filter(|&k| TABLE[k].size != 7).collect();
        assert_eq!(small, [25, 33, 41, 49, 57]);
        assert_eq!(TABLE[25].size, 5);
        assert_eq!(TABLE[33].size, 3);
    }

    #[test]
    fn the_grid_of_clips_starts_at_the_offset_and_the_edge_cuts_the_first_clip() {
        let r = row(7, -2, 8, 8, 32, 16, 0.95, Drc);
        // 20 cells: starts at -2, 5, 12, 19.
        let c = clips(&r, 20, 1);
        let xs: Vec<(usize, usize)> = c.iter().map(|c| (c.0.0, c.1.0)).collect();
        assert_eq!(xs, [(0, 4), (5, 11), (12, 18), (19, 19)]);
        // Columns outer, rows inner.
        let c = clips(&r, 10, 10);
        assert_eq!(c.len(), 4);
        assert_eq!((c[0].0, c[0].1), ((0, 0), (4, 4)));
        assert_eq!((c[1].0, c[1].1), ((0, 5), (4, 9)));
        assert_eq!((c[2].0, c[2].1), ((5, 0), (9, 4)));
        // Offset 0 starts at the edge; a grid smaller than a clip is one clip.
        let r0 = row(7, 0, 8, 8, 32, 16, 0.95, Drc);
        assert_eq!(clips(&r0, 3, 2), [((0, 0), (2, 1))]);
        assert_eq!(clips(&r0, 0, 2).len(), 0);
    }

    #[test]
    fn every_cell_lies_in_one_clip_at_every_offset() {
        for off in [0, -1, -2, -3, -4, -5, -6] {
            let r = row(7, off, 8, 8, 32, 16, 0.95, Drc);
            let (nx, ny) = (23, 17);
            let mut seen = vec![0u8; nx * ny];
            for ((x0, y0), (x1, y1)) in clips(&r, nx, ny) {
                for y in y0..=y1 {
                    for x in x0..=x1 {
                        seen[y * nx + x] += 1;
                    }
                }
            }
            assert!(seen.iter().all(|&n| n == 1), "offset {off}");
        }
    }

    #[test]
    fn a_marker_counts_for_a_clip_within_the_safe_distance_edges_touching() {
        let clip = Rect {
            lo: Point { x: 0, y: 0 },
            hi: Point {
                x: 10_000,
                y: 10_000,
            },
        };
        let at = |x0: i32, x1: i32| Rect {
            lo: Point { x: x0, y: 100 },
            hi: Point { x: x1, y: 200 },
        };
        assert!(near(clip, at(5000, 5100)));
        assert!(near(clip, at(10_500, 10_600)));
        assert!(!near(clip, at(10_501, 10_600)));
        assert!(near(clip, at(-600, -500)));
        assert!(!near(clip, at(-700, -501)));
    }

    #[test]
    fn a_clip_is_written_back_when_no_worse_and_a_rip_of_everything_when_at_most_five_times() {
        let drc = TABLE[3];
        let all = TABLE[1];
        let near = TABLE[23];
        assert!(written_back(&drc, 4, 4));
        assert!(!written_back(&drc, 5, 4));
        assert!(written_back(&near, 3, 4));
        assert!(!written_back(&near, 5, 4));
        assert!(written_back(&all, 20, 4));
        assert!(!written_back(&all, 21, 4));
        assert!(written_back(&all, 0, 0));
        assert!(!written_back(&all, 1, 0));
    }
}
