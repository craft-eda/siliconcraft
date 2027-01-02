//! Tiles: the macros of one master in one cluster as an array of rows and columns.
//!
//! Hier-RTLMP groups the macros of a cluster by footprint so that one group tiles without
//! dead space, and the shapes of a macro cluster are its tilings that fit the outline (section
//! IV-A, step 5, and section V). Here a tile is `r` rows of `c` columns, filled row by row,
//! the last row partly. Every other column is mirrored about the y axis and every other row
//! about the x axis (where the master's symmetry allows), so that neighbours stand back to
//! back or pin side to pin side; four patterns choose whether the first row and the first
//! column are mirrored, and the finish picks one per tile. Neighbours are spaced by the sum of their keep-outs on the
//! sides that face each other: half the channel on a side with pins, the halo on a side
//! without, which is the pin-aware channel rule of the reference implementation
//! (`src/mpl/src/clusterEngine.cpp` of the reference implementation). The outer keep-out of a tile is the larger of its two opposite sides
//! over the patterns, on both, and the block of a tiling is that of its largest pattern, so
//! that any pattern and any mirror of the whole tile keep every spacing.

use craft_core::geom::Orient;

use crate::problem::{BOTTOM, LEFT, Problem, RIGHT, TOP};

/// An upright orientation as two mirror bits: about the y axis (x flips) and about the x axis
/// (y flips).
#[must_use]
pub fn bits(o: Orient) -> (bool, bool) {
    match o {
        Orient::FN => (true, false),
        Orient::FS => (false, true),
        Orient::S => (true, true),
        _ => (false, false),
    }
}

/// The upright orientation of two mirror bits.
#[must_use]
pub fn of_bits(mx: bool, my: bool) -> Orient {
    match (mx, my) {
        (false, false) => Orient::N,
        (true, false) => Orient::FN,
        (false, true) => Orient::FS,
        (true, true) => Orient::S,
    }
}

/// `o` mirrored by `f` (both upright).
#[must_use]
pub fn compose(o: Orient, f: Orient) -> Orient {
    let (a, b) = bits(o);
    let (c, d) = bits(f);
    of_bits(a ^ c, b ^ d)
}

/// One tiling of a group.
#[derive(Clone, Debug, PartialEq)]
pub struct Shape {
    /// Rows.
    pub rows: u32,
    /// Columns.
    pub cols: u32,
    /// The size of the block with its outer keep-outs, in DBU.
    pub w: i64,
    /// The height of the block with its outer keep-outs.
    pub h: i64,
    /// The outer keep-out along x and y.
    pub keep: [i64; 2],
    /// Per pattern ([`PATTERNS`]): the lower-left corner of each macro from the lower-left
    /// corner of the block, in the order of the group, unmirrored.
    pub corner: Vec<Vec<[i64; 2]>>,
    /// Per pattern: the orientation of each macro, unmirrored.
    pub orient: Vec<Vec<Orient>>,
}

/// The patterns of a tile: bit 0 mirrors the even rows instead of the odd ones about the x
/// axis, bit 1 the even columns instead of the odd ones about the y axis. Pattern 0 stands
/// the first two rows back to back, pattern 1 pin side to pin side.
pub const PATTERNS: usize = 4;

impl Shape {
    /// The corner and orientation of macro `k` in pattern `v` when the whole tile is mirrored
    /// by `f`, with `size` the macro size.
    #[must_use]
    pub fn macro_at(&self, k: usize, v: usize, f: Orient, size: [i64; 2]) -> ([i64; 2], Orient) {
        let (mx, my) = bits(f);
        let [x, y] = self.corner[v][k];
        let x = if mx { self.w - x - size[0] } else { x };
        let y = if my { self.h - y - size[1] } else { y };
        ([x, y], compose(self.orient[v][k], f))
    }
}

/// The tilings of `count` macros of master `m` that fit a `limit` box, from one row up. Each
/// tiling has the block of the largest of its patterns, and every pattern is centred in it.
#[must_use]
pub fn shapes(p: &Problem, m: u32, count: u32, limit: [i64; 2]) -> Vec<Shape> {
    let ms = &p.masters[m as usize];
    let (can_x, can_y) = (
        ms.orients.contains(&Orient::FN),
        ms.orients.contains(&Orient::FS),
    );
    let both = ms.orients.contains(&Orient::S);
    let orient_at = |v: usize, row: u32, col: u32| {
        let my = can_y && (row + u32::from(v & 1 == 1)) % 2 == 1;
        let mx = can_x && (col + u32::from(v & 2 == 2)) % 2 == 1;
        if mx && my && !both {
            Orient::FN
        } else {
            of_bits(mx, my)
        }
    };
    let size = [i64::from(ms.size.x), i64::from(ms.size.y)];
    let mut out = Vec::new();
    let mut last_cols = 0;
    for rows in 1..=count {
        let cols = count.div_ceil(rows);
        if cols == last_cols {
            continue;
        }
        last_cols = cols;
        let rows = count.div_ceil(cols);
        // Per pattern: column positions from the gaps of row 0, row positions from the gaps of
        // column 0, and the outer keep-outs.
        let mut pat = Vec::with_capacity(PATTERNS);
        for v in 0..PATTERNS {
            let mut xs = vec![0_i64; cols as usize];
            for j in 1..cols {
                let a = p.keepout(m, orient_at(v, 0, j - 1));
                let b = p.keepout(m, orient_at(v, 0, j));
                xs[j as usize] =
                    xs[j as usize - 1] + size[0] + i64::from(a[RIGHT]) + i64::from(b[LEFT]);
            }
            let mut ys = vec![0_i64; rows as usize];
            for i in 1..rows {
                let a = p.keepout(m, orient_at(v, i - 1, 0));
                let b = p.keepout(m, orient_at(v, i, 0));
                ys[i as usize] =
                    ys[i as usize - 1] + size[1] + i64::from(a[TOP]) + i64::from(b[BOTTOM]);
            }
            let first = p.keepout(m, orient_at(v, 0, 0));
            let last_col = p.keepout(m, orient_at(v, 0, cols - 1));
            let last_row = p.keepout(m, orient_at(v, rows - 1, 0));
            let kx = i64::from(first[LEFT].max(last_col[RIGHT]));
            let ky = i64::from(first[BOTTOM].max(last_row[TOP]));
            pat.push((xs, ys, kx, ky));
        }
        let kx = pat.iter().map(|q| q.2).max().unwrap_or(0);
        let ky = pat.iter().map(|q| q.3).max().unwrap_or(0);
        let iw = pat
            .iter()
            .map(|q| q.0[cols as usize - 1] + size[0])
            .max()
            .unwrap_or(0);
        let ih = pat
            .iter()
            .map(|q| q.1[rows as usize - 1] + size[1])
            .max()
            .unwrap_or(0);
        let (w, h) = (iw + 2 * kx, ih + 2 * ky);
        if w > limit[0] || h > limit[1] {
            continue;
        }
        let mut corner = Vec::with_capacity(PATTERNS);
        let mut orient = Vec::with_capacity(PATTERNS);
        for (v, (xs, ys, _, _)) in pat.iter().enumerate() {
            let ox = kx + (iw - (xs[cols as usize - 1] + size[0])) / 2;
            let oy = ky + (ih - (ys[rows as usize - 1] + size[1])) / 2;
            let mut c = Vec::with_capacity(count as usize);
            let mut o = Vec::with_capacity(count as usize);
            for k in 0..count {
                let (i, j) = (k / cols, k % cols);
                c.push([ox + xs[j as usize], oy + ys[i as usize]]);
                o.push(orient_at(v, i, j));
            }
            corner.push(c);
            orient.push(o);
        }
        out.push(Shape {
            rows,
            cols,
            w,
            h,
            keep: [kx, ky],
            corner,
            orient,
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use craft_core::geom::{Point, Rect};
    use craft_db::Csr;
    use sc_place::{ObjTable, PlaceModel, RowModel};

    use super::*;
    use crate::problem::{MacroMaster, NONE, Scope};

    /// A problem with one master of 100 by 50 DBU, its pins on the bottom edge, a halo of 2 and
    /// a channel of 20.
    fn problem() -> Problem {
        let empty = || Csr::from_pairs(0, std::iter::empty::<(usize, sc_place::PinRef)>);
        Problem {
            outline: Rect {
                lo: Point { x: 0, y: 0 },
                hi: Point { x: 1000, y: 1000 },
            },
            grid: 1,
            dbu_per_um: 1000,
            halo: 2,
            channel: [20, 20],
            masters: vec![MacroMaster {
                name: "m".into(),
                size: Point { x: 100, y: 50 },
                orients: vec![Orient::N, Orient::S, Orient::FN, Orient::FS],
                pins: [0, 3, 0, 0],
            }],
            macros: Vec::new(),
            obstacles: Vec::new(),
            scopes: vec![Scope {
                path: String::new(),
                parent: NONE,
                cells: 0,
                area: 0,
            }],
            obj_scope: Vec::new(),
            model: PlaceModel {
                objs: ObjTable::default(),
                nets: empty(),
                obj_pins: Csr::from_pairs(0, std::iter::empty::<(usize, u32)>),
                pin_c2: Vec::new(),
                pin_origin: Vec::new(),
                rows: RowModel::default(),
                region: Rect::default(),
                dbu_per_um: 1000,
                blockages: Vec::new(),
            },
        }
    }

    /// Four macros: one row, two by two and one column. In two by two, pattern 0 stands the
    /// rows back to back (two halos between them) and pattern 1 pin side to pin side (one
    /// channel); the block is the larger of both, each centred in it, with the outer keep-out
    /// of half the channel above and below and the halo left and right.
    #[test]
    fn tilings_space_neighbours_by_their_facing_keepouts() {
        let p = problem();
        let sh = shapes(&p, 0, 4, [1000, 1000]);
        let dims: Vec<(u32, u32, i64, i64)> =
            sh.iter().map(|s| (s.rows, s.cols, s.w, s.h)).collect();
        assert_eq!(dims, [(1, 4, 416, 70), (2, 2, 208, 140), (4, 1, 104, 264)]);
        let two = &sh[1];
        assert_eq!(two.keep, [2, 10]);
        assert_eq!(two.corner[0], [[2, 18], [106, 18], [2, 72], [106, 72]]);
        assert_eq!(
            two.orient[0],
            [Orient::N, Orient::FN, Orient::FS, Orient::S]
        );
        assert_eq!(two.corner[1], [[2, 10], [106, 10], [2, 80], [106, 80]]);
        assert_eq!(
            two.orient[1],
            [Orient::FS, Orient::S, Orient::N, Orient::FN]
        );
        // Mirrored about x as a whole: the top row comes down and keeps its gap.
        assert_eq!(
            two.macro_at(0, 0, Orient::FS, [100, 50]),
            ([2, 72], Orient::FS)
        );
        // A tiling wider than the limit is left out.
        assert_eq!(shapes(&p, 0, 4, [300, 1000]).len(), 2);
    }
}
