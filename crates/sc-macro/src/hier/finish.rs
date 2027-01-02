//! From the kept annealing run to macro placements.
//!
//! 1. Each macro takes its place in the tile of its group, at the corner of the block.
//! 2. Pusher: each tile, nearest to an edge first, moves along each axis to the nearer core
//!    edge when that edge is closer than one macro and no other tile and no obstacle stands in
//!    the way; its keep-out on that side then lies outside the core. This is the rule of the
//!    pusher of the reference implementation (`src/mpl/src/pusher.cpp`).
//! 3. Patterns and flips: each tile in turn takes the pattern ([`super::tile::PATTERNS`]) and
//!    the mirror of the whole tile (none, about y, about x, both) that, first, faces no pin
//!    side to a core edge closer than half the channel and, second, gives the least
//!    half-perimeter wirelength of the nets of its macros, with the real pins of every macro,
//!    a standard cell at the centre of its cluster's block and an I/O pin where it is.
//!    Hier-RTLMP flips all the macros of a cluster (section VI-B, Op4); the reference
//!    implementation flips after placement on real wirelength (`src/mpl/src/hier_rtlmp.cpp`). Two
//!    passes over the tiles; ties keep the current choice.
//! 4. Every corner is rounded down to the manufacturing grid, up when that leaves the core.
//!
//! Serial: the work is the pins of the nets of the macros, a few times over, which is small
//! next to the annealing.

use craft_api::diag::Diagnostic;
use craft_core::geom::{Orient, Point};

use super::anneal::{Model, Run};
use super::cluster::Clusters;
use super::nets::Bundled;
use super::tile::{PATTERNS, Shape, compose};
use crate::problem::{NONE, Placement, Problem};

const MIRRORS: [Orient; 4] = [Orient::N, Orient::FN, Orient::FS, Orient::S];

/// The placements of the macros of `p` from `run`.
///
/// # Errors
/// None today; the signature leaves room for a check of the run.
#[allow(
    clippy::too_many_lines,
    reason = "the four steps of the module documentation"
)]
pub fn finish(
    p: &Problem,
    cl: &Clusters,
    hard: &[Vec<Shape>],
    model: &Model<'_>,
    net: &Bundled,
    run: &Run,
) -> Result<Vec<Placement>, Diagnostic> {
    let o = p.outline;
    let olo = [i64::from(o.lo.x), i64::from(o.lo.y)];
    let ohi = [i64::from(o.hi.x), i64::from(o.hi.y)];
    let ns = model.soft();
    let nh = hard.len();
    // Tile boxes with their keep-outs, absolute.
    let mut boxes: Vec<[i64; 4]> = (0..nh)
        .map(|g| {
            let b = ns + g;
            let (w, h) = model.shape(b, run.shape[b]);
            let x = olo[0] + run.at[b][0];
            let y = olo[1] + run.at[b][1];
            [x, y, x + w, y + h]
        })
        .collect();
    let keep: Vec<[i64; 2]> = (0..nh)
        .map(|g| model.keep(ns + g, run.shape[ns + g]))
        .collect();
    let obstacles: Vec<[i64; 4]> = p
        .obstacles
        .iter()
        .map(|r| {
            [
                i64::from(r.lo.x),
                i64::from(r.lo.y),
                i64::from(r.hi.x),
                i64::from(r.hi.y),
            ]
        })
        .collect();

    // Pusher.
    let dist = |bx: &[i64; 4], k: [i64; 2]| -> [i64; 4] {
        [
            bx[0] + k[0] - olo[0],
            bx[1] + k[1] - olo[1],
            ohi[0] - (bx[2] - k[0]),
            ohi[1] - (bx[3] - k[1]),
        ]
    };
    let mut order: Vec<(i64, usize)> = (0..nh)
        .map(|g| (*dist(&boxes[g], keep[g]).iter().min().unwrap_or(&0), g))
        .collect();
    order.sort_unstable();
    for &(_, g) in &order {
        let d = dist(&boxes[g], keep[g]);
        let ms = &p.masters[p.macros[cl.groups[g].0[0] as usize].master as usize];
        let size = [i64::from(ms.size.x), i64::from(ms.size.y)];
        // Along each axis toward the nearer edge, when it is closer than one macro.
        for side in [
            if d[0] <= d[2] { 0 } else { 2 },
            if d[1] <= d[3] { 1 } else { 3 },
        ] {
            let need = d[side];
            if need <= 0 || need >= size[side % 2] {
                continue;
            }
            let me = boxes[g];
            let room = boxes
                .iter()
                .enumerate()
                .filter(|&(h, _)| h != g)
                .map(|(_, b)| *b)
                .chain(obstacles.iter().copied())
                .filter_map(|b| gap(&me, &b, side))
                .min()
                .unwrap_or(i64::MAX);
            if room >= need {
                let (dx, dy) = match side {
                    0 => (-need, 0),
                    1 => (0, -need),
                    2 => (need, 0),
                    _ => (0, need),
                };
                boxes[g] = [me[0] + dx, me[1] + dy, me[2] + dx, me[3] + dy];
            }
        }
    }

    // Macro corners per tile, pattern and mirror.
    let mut mirror = vec![(0_usize, Orient::N); nh];
    let place_tile = |g: usize, (v, f): (usize, Orient), out: &mut Vec<(Point, Orient)>| {
        let (macros, _) = &cl.groups[g];
        let sh = &hard[g][run.shape[ns + g] as usize];
        let size = p.masters[p.macros[macros[0] as usize].master as usize].size;
        for (k, &m) in macros.iter().enumerate() {
            let (c, or) = sh.macro_at(k, v, f, [i64::from(size.x), i64::from(size.y)]);
            let x = boxes[g][0] + c[0];
            let y = boxes[g][1] + c[1];
            out[m as usize] = (
                Point {
                    x: i32::try_from(x).unwrap_or(i32::MAX),
                    y: i32::try_from(y).unwrap_or(i32::MAX),
                },
                or,
            );
        }
    };
    let mut at = vec![(Point { x: 0, y: 0 }, Orient::N); p.macros.len()];
    for g in 0..nh {
        place_tile(g, (0, Orient::N), &mut at);
    }

    // Flips on real pins.
    let soft2: Vec<[i64; 2]> = (0..ns)
        .map(|b| {
            let (w, h) = model.shape(b, run.shape[b]);
            [
                2 * (olo[0] + run.at[b][0]) + w,
                2 * (olo[1] + run.at[b][1]) + h,
            ]
        })
        .collect();
    let io2: Vec<[i64; 2]> = net
        .io
        .iter()
        .map(|q| [q[0] + 2 * olo[0], q[1] + 2 * olo[1]])
        .collect();
    let soft_n = net.soft as usize;
    let mac_n = net.macros as usize;
    let hpwl = |nets: &[u32], at: &[(Point, Orient)]| -> i64 {
        let mut total = 0;
        for &n in nets {
            let mut lo = [i64::MAX; 2];
            let mut hi = [i64::MIN; 2];
            for pr in p.model.nets.row(n as usize) {
                let v = net.obj_node[pr.obj as usize];
                if v == NONE {
                    continue;
                }
                let v = v as usize;
                let q = if v < soft_n {
                    soft2[v]
                } else if v < soft_n + mac_n {
                    let (c, or) = at[v - soft_n];
                    let off = p.model.pin_off2(pr.obj as usize, pr.slot as usize, or);
                    [2 * i64::from(c.x) + off[0], 2 * i64::from(c.y) + off[1]]
                } else {
                    io2[v - soft_n - mac_n]
                };
                lo = [lo[0].min(q[0]), lo[1].min(q[1])];
                hi = [hi[0].max(q[0]), hi[1].max(q[1])];
            }
            if lo[0] <= hi[0] {
                total += (hi[0] - lo[0]) + (hi[1] - lo[1]);
            }
        }
        total
    };
    let tile_nets: Vec<Vec<u32>> = (0..nh)
        .map(|g| {
            let mut v: Vec<u32> = cl.groups[g]
                .0
                .iter()
                .flat_map(|&m| net.macro_nets[m as usize].iter().copied())
                .collect();
            v.sort_unstable();
            v.dedup();
            v
        })
        .collect();
    // A pin side may not face a core edge closer than half the channel.
    let faces_edge = |g: usize, at: &[(Point, Orient)]| -> bool {
        cl.groups[g].0.iter().any(|&m| {
            let mac = &p.macros[m as usize];
            let (c, or) = at[m as usize];
            let sz = p.size(mac.master, or);
            let ms = &p.masters[mac.master as usize];
            let gaps = [
                i64::from(c.x) - olo[0],
                i64::from(c.y) - olo[1],
                ohi[0] - i64::from(c.x) - i64::from(sz.x),
                ohi[1] - i64::from(c.y) - i64::from(sz.y),
            ];
            (0..4).any(|s| ms.has_pins(or, s) && gaps[s] < i64::from(p.channel[s % 2] / 2))
        })
    };
    for _ in 0..2 {
        for g in 0..nh {
            let ms = &p.masters[p.macros[cl.groups[g].0[0] as usize].master as usize];
            let sh = &hard[g][run.shape[ns + g] as usize];
            // (faces an edge, wirelength, choice); the current choice first, so ties keep it.
            let mut best: Option<(bool, i64, (usize, Orient))> = None;
            let cur = mirror[g];
            let mut options = vec![cur];
            for v in 0..PATTERNS {
                for f in MIRRORS {
                    if (v, f) != cur {
                        options.push((v, f));
                    }
                }
            }
            for choice in options {
                let (v, f) = choice;
                if !sh.orient[v]
                    .iter()
                    .all(|&q| ms.orients.contains(&compose(q, f)))
                {
                    continue;
                }
                place_tile(g, choice, &mut at);
                let key = (faces_edge(g, &at), hpwl(&tile_nets[g], &at), choice);
                if best.is_none_or(|b| (key.0, key.1) < (b.0, b.1)) {
                    best = Some(key);
                }
            }
            if let Some(b) = best {
                mirror[g] = b.2;
            }
            place_tile(g, mirror[g], &mut at);
        }
    }

    // Grid.
    let grid = p.grid;
    let out = p
        .macros
        .iter()
        .zip(at)
        .map(|(mac, (c, or))| {
            let size = p.size(mac.master, or);
            let snap = |v: i32, lo: i32, hi: i32, s: i32| {
                let mut x = v.div_euclid(grid) * grid;
                if x < lo {
                    x += grid;
                }
                if x + s > hi {
                    x -= grid;
                }
                x
            };
            Placement {
                at: Point {
                    x: snap(c.x, o.lo.x, o.hi.x, size.x),
                    y: snap(c.y, o.lo.y, o.hi.y, size.y),
                },
                orient: or,
            }
        })
        .collect();
    Ok(out)
}

/// The room box `me` has to move toward `side` (0 left, 1 bottom, 2 right, 3 top) before it
/// meets `b`, or `None` when `b` is not in its way.
fn gap(me: &[i64; 4], b: &[i64; 4], side: usize) -> Option<i64> {
    let across_y = me[1] < b[3] && b[1] < me[3];
    let across_x = me[0] < b[2] && b[0] < me[2];
    match side {
        0 if across_y && b[2] <= me[0] => Some(me[0] - b[2]),
        2 if across_y && b[0] >= me[2] => Some(b[0] - me[2]),
        1 if across_x && b[3] <= me[1] => Some(me[1] - b[3]),
        3 if across_x && b[1] >= me[3] => Some(b[1] - me[3]),
        _ => None,
    }
}
