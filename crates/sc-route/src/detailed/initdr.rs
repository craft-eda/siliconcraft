//! Row 0 of the repair: the first pass, as `TritonRoute` makes it (`FlexDR_init.cpp`,
//! `FlexDR.cpp` in `OpenROAD` at the pinned commit; `docs/references.toml` key `openroad-drt-dr`).
//!
//! The die is tiled in clips of row 0 of the table and every clip is routed, the clips of a
//! colour at once. A clip takes every net that has a guide cell in it or a pin in it. The guide
//! cells of a net in the clip fall into connected parts (cells that touch on a layer, and the
//! cells above each other), and each part is a sub-net: its terminals are the pins in it and the
//! points where its guide leaves the clip. A part with fewer than two terminals is not routed.
//!
//! **Metal at the start.** The reference starts row 0 from the wires of track assignment
//! (`crate::ta`). A clip has none of them inside it (every net with metal there starts empty),
//! and the wires outside it are the metal of their nets: fixed shapes of the clip. A wire that a
//! clip of a lower colour has run is gone, replaced by the routes of that clip, so the clip reads
//! the wires only in the clips of its own and higher colours (`TaMetal::pieces`).
//!
//! **Points on the clip edge.** They come from the wires of track assignment too: a wire that
//! crosses an edge of the clip (a `GCell` boundary on the edge, after its start and not after its
//! end) gives the point where the track meets the edge (`TaMetal::edge_points`). Each point is a
//! terminal of the part of the guide nearest to it, whatever the neighbour has done. The wires
//! are read only, so the points are the same at any thread count.
//!
//! **Parallel.** The members of all clips are found per chunk of nets and then scattered once
//! into the lists of the clips (one pass over the pairs, in net order). The sub-nets of a clip
//! are made per clip of a colour. Memory: the pairs of the clips and nets that meet, the size
//! of the guides, and per clip the cells of its members.

#![allow(
    clippy::many_single_char_names,
    clippy::too_many_lines,
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss,
    reason = "the notation of the guide: layers, columns, rows; cell indexes are 16 bits"
)]

use rstar::primitives::{GeomWithData, Rectangle};
use rstar::{AABB, RTree};
use sc_core::geom::{Point, Rect};

use super::graph::Kit;
use super::prep::{NetGuide, cell_of};
use super::repair::RWin;
use super::{RoutedWire, Terminal};
use crate::ta::TaWire;

/// Nets per task of the pass that finds the members.
const GRAIN: usize = 1 << 10;

/// The clips of an iteration by the `GCell` they start at, to find the clip of a `GCell` and its
/// colour.
pub(super) struct ClipMap {
    cols: Vec<u16>,
    rows: Vec<u16>,
    /// Per row, then column: the index of the clip in the list, `u32::MAX` for none.
    at: Vec<u32>,
    colour: Vec<u32>,
}

impl ClipMap {
    /// The map of the clips `wins`.
    pub(super) fn new(wins: &[RWin]) -> ClipMap {
        let mut cols: Vec<u16> = wins.iter().map(|w| w.lo.0).collect();
        let mut rows: Vec<u16> = wins.iter().map(|w| w.lo.1).collect();
        cols.sort_unstable();
        cols.dedup();
        rows.sort_unstable();
        rows.dedup();
        let mut at = vec![u32::MAX; cols.len() * rows.len()];
        for (i, w) in wins.iter().enumerate() {
            if let (Ok(c), Ok(r)) = (cols.binary_search(&w.lo.0), rows.binary_search(&w.lo.1)) {
                at[r * cols.len() + c] = i as u32;
            }
        }
        ClipMap {
            cols,
            rows,
            at,
            colour: wins.iter().map(|w| w.colour).collect(),
        }
    }

    /// The index of the clip that holds `GCell` (`x`, `y`).
    pub(super) fn clip_at(&self, x: u16, y: u16) -> Option<usize> {
        let c = self.cols.partition_point(|&s| s <= x).checked_sub(1)?;
        let r = self.rows.partition_point(|&s| s <= y).checked_sub(1)?;
        match self.at[r * self.cols.len() + c] {
            u32::MAX => None,
            i => Some(i as usize),
        }
    }

    /// Whether the wires of track assignment in `GCell` (`x`, `y`) are still there when clip `me`
    /// runs: it is in no clip, or in another clip of the colour of `me` or a higher one.
    fn keeps(&self, x: u16, y: u16, me: usize) -> bool {
        self.clip_at(x, y)
            .is_none_or(|i| i != me && self.colour[i] >= self.colour[me])
    }
}

/// The nets of each clip: the nets with a guide cell or a pin in it, by net index, sorted.
pub(super) fn members(guides: &[NetGuide], map: &ClipMap, clips: usize) -> Vec<Vec<u32>> {
    let chunks = guides.len().div_ceil(GRAIN);
    let parts: Vec<Vec<(u32, u32)>> = sc_kernel::map_range(chunks, |c| {
        let (s, e) = (c * GRAIN, ((c + 1) * GRAIN).min(guides.len()));
        let mut v: Vec<(u32, u32)> = Vec::new();
        for (n, g) in guides[s..e].iter().enumerate() {
            let net = (s + n) as u32;
            let first = v.len();
            for &(_, x, y) in &g.cells {
                if let Some(i) = map.clip_at(x, y) {
                    v.push((i as u32, net));
                }
            }
            for &(x, y) in &g.term_cell {
                if let Some(i) = map.clip_at(x, y) {
                    v.push((i as u32, net));
                }
            }
            v[first..].sort_unstable();
            let mut keep = first;
            for k in first..v.len() {
                if keep == first || v[keep - 1] != v[k] {
                    v[keep] = v[k];
                    keep += 1;
                }
            }
            v.truncate(keep);
        }
        v
    });
    let mut out: Vec<Vec<u32>> = vec![Vec::new(); clips];
    for part in parts {
        for (i, net) in part {
            out[i as usize].push(net);
        }
    }
    out
}

/// One part of a net in a clip.
#[derive(Clone, Debug, Default)]
pub(super) struct SubNet {
    /// The terminals: layer, point, the pin when it is one. The pins by index come first, then
    /// the points of the clip edge.
    pub terms: Vec<(u8, Point, Option<u32>)>,
}

/// What a net brings to a clip.
pub(super) struct NetIn<'a> {
    pub guide: &'a NetGuide,
    /// The terminals now.
    pub terminals: &'a [Terminal],
    /// The points of its wires of track assignment on the edge of the clip: layer, point.
    pub edge: &'a [(u8, Point)],
}

/// What clip `me` of row 0 reads of track assignment.
#[derive(Clone, Copy)]
pub(super) struct Row0<'a> {
    pub metal: &'a TaMetal,
    pub map: &'a ClipMap,
    pub me: usize,
}

type Tree = RTree<GeomWithData<Rectangle<[i32; 2]>, u32>>;

/// The wires of track assignment, for the clips of row 0 to read.
pub(super) struct TaMetal {
    /// The wires the reference keeps (it drops the dummies of one DBU).
    wires: Vec<TaWire>,
    tree: Tree,
}

impl TaMetal {
    /// The metal of `wires`.
    pub(super) fn new(kit: &Kit<'_>, wires: &[TaWire]) -> TaMetal {
        let wires: Vec<TaWire> = wires
            .iter()
            .filter(|w| w.hi >= w.lo && w.hi - w.lo != 1 && usize::from(w.layer) < kit.layers.len())
            .copied()
            .collect();
        let items: Vec<_> = wires
            .iter()
            .enumerate()
            .map(|(i, w)| {
                let (a, b) = corners(kit, w);
                GeomWithData::new(Rectangle::from_corners([a.x, a.y], [b.x, b.y]), i as u32)
            })
            .collect();
        TaMetal {
            wires,
            tree: RTree::bulk_load(items),
        }
    }

    /// The wires that meet the closed rectangle `r`, by index.
    fn near(&self, r: Rect) -> Vec<u32> {
        let mut v: Vec<u32> = self
            .tree
            .locate_in_envelope_intersecting(AABB::from_corners([r.lo.x, r.lo.y], [r.hi.x, r.hi.y]))
            .map(|g| g.data)
            .collect();
        v.sort_unstable();
        v
    }

    /// The points of the wires on the edge of the clip `win`: net, layer and point, sorted. A
    /// wire gives a point at a `GCell` boundary on the edge that lies after its start and not
    /// after its end, when its track runs through the clip.
    pub(super) fn edge_points(&self, kit: &Kit<'_>, win: &RWin) -> Vec<(u32, u8, Point)> {
        let mut out: Vec<(u32, u8, Point)> = Vec::new();
        for i in self.near(win.rect) {
            let w = self.wires[i as usize];
            if w.hi - w.lo <= 1 {
                continue;
            }
            let horizontal = kit.layers[usize::from(w.layer)].horizontal;
            // The `GCell` row or column of the track must be one of the clip.
            let (inside, edges): (bool, [i32; 2]) = if horizontal {
                let r = cell_of(kit.ys, w.track);
                (
                    r >= win.lo.1 && r <= win.hi.1,
                    [
                        kit.xs[usize::from(win.lo.0)],
                        kit.xs[usize::from(win.hi.0) + 1],
                    ],
                )
            } else {
                let c = cell_of(kit.xs, w.track);
                (
                    c >= win.lo.0 && c <= win.hi.0,
                    [
                        kit.ys[usize::from(win.lo.1)],
                        kit.ys[usize::from(win.hi.1) + 1],
                    ],
                )
            };
            if !inside {
                continue;
            }
            for e in edges {
                if w.lo < e && e <= w.hi {
                    let at = if horizontal {
                        Point { x: e, y: w.track }
                    } else {
                        Point { x: w.track, y: e }
                    };
                    out.push((w.net, w.layer, at));
                }
            }
        }
        out.sort_unstable_by_key(|&(n, l, p)| (n, l, p.x, p.y));
        out.dedup();
        out
    }

    /// The metal the clip `me` reads inside `q` while it runs: the wires in the clips that have
    /// not run (its own colour and higher) and in no clip, cut at the `GCell` boundaries and
    /// joined again where they stay. Net index and wire, in the order of the wires.
    pub(super) fn pieces(
        &self,
        kit: &Kit<'_>,
        map: &ClipMap,
        me: usize,
        q: Rect,
    ) -> Vec<(u32, RoutedWire)> {
        let mut out: Vec<(u32, RoutedWire)> = Vec::new();
        for i in self.near(q) {
            let w = self.wires[i as usize];
            let horizontal = kit.layers[usize::from(w.layer)].horizontal;
            let (along_b, across_b) = if horizontal {
                (kit.xs, kit.ys)
            } else {
                (kit.ys, kit.xs)
            };
            let (q0, q1) = if horizontal {
                (q.lo.x, q.hi.x)
            } else {
                (q.lo.y, q.hi.y)
            };
            let (a0, a1) = (w.lo.max(q0), w.hi.min(q1));
            if a0 > a1 {
                continue;
            }
            let across = cell_of(across_b, w.track);
            // The pieces between the boundaries inside the range.
            let mut cuts: Vec<i32> = vec![a0];
            let first = along_b.partition_point(|&b| b <= a0);
            let last = along_b.partition_point(|&b| b < a1);
            cuts.extend_from_slice(&along_b[first..last.max(first)]);
            cuts.push(a1);
            let at = |v: i32| {
                if horizontal {
                    Point { x: v, y: w.track }
                } else {
                    Point { x: w.track, y: v }
                }
            };
            let mut run: Option<(i32, i32)> = None;
            for pair in cuts.windows(2) {
                let (s, e) = (pair[0], pair[1]);
                let along = cell_of(along_b, s);
                let (cx, cy) = if horizontal {
                    (along, across)
                } else {
                    (across, along)
                };
                if map.keeps(cx, cy, me) {
                    run = Some(run.map_or((s, e), |(r, _)| (r, e)));
                } else if let Some((r, e)) = run.take() {
                    out.push((
                        w.net,
                        RoutedWire {
                            layer: w.layer,
                            a: at(r),
                            b: at(e),
                        },
                    ));
                }
            }
            if let Some((r, e)) = run {
                out.push((
                    w.net,
                    RoutedWire {
                        layer: w.layer,
                        a: at(r),
                        b: at(e),
                    },
                ));
            }
        }
        out
    }
}

/// The end points of a wire of track assignment.
fn corners(kit: &Kit<'_>, w: &TaWire) -> (Point, Point) {
    if kit.layers[usize::from(w.layer)].horizontal {
        (
            Point {
                x: w.lo,
                y: w.track,
            },
            Point {
                x: w.hi,
                y: w.track,
            },
        )
    } else {
        (
            Point {
                x: w.track,
                y: w.lo,
            },
            Point {
                x: w.track,
                y: w.hi,
            },
        )
    }
}

fn find(p: &mut [u32], mut a: u32) -> u32 {
    while p[a as usize] != a {
        p[a as usize] = p[p[a as usize] as usize];
        a = p[a as usize];
    }
    a
}

/// The sub-nets of a net in the clip `win`: one per connected part of its guide cells in the
/// clip that has two terminals or more.
pub(super) fn sub_nets(kit: &Kit<'_>, n: &NetIn<'_>, win: &RWin) -> Vec<SubNet> {
    let (lo, hi) = (win.lo, win.hi);
    // The guide cells inside the clip, sorted by layer, column, row. The cells of a layer are
    // sorted by column, so the columns of the clip are one range.
    let mut cells: Vec<(u8, u16, u16)> = Vec::new();
    let all = &n.guide.cells;
    let layers = kit.layers.len();
    for l in 0..layers as u8 {
        let a = all.partition_point(|c| (c.0, c.1) < (l, lo.0));
        let b = all.partition_point(|c| (c.0, c.1) <= (l, hi.0));
        cells.extend(all[a..b].iter().filter(|c| c.2 >= lo.1 && c.2 <= hi.1));
    }
    if cells.is_empty() {
        return Vec::new();
    }
    let index = |c: (u8, u16, u16)| cells.binary_search(&c).ok();
    let mut parent: Vec<u32> = (0..cells.len() as u32).collect();
    // Guide rectangles that meet in the plane, on any layer, along an edge or at a corner, are one
    // part.
    let mut flat: Vec<((u16, u16), u32)> = cells
        .iter()
        .enumerate()
        .map(|(i, c)| ((c.1, c.2), i as u32))
        .collect();
    flat.sort_unstable();
    for (i, &(_, x, y)) in cells.iter().enumerate() {
        for (dx, dy) in [(0i32, 0i32), (0, 1), (1, -1), (1, 0), (1, 1)] {
            let ny = i32::from(y) + dy;
            if ny < 0 {
                continue;
            }
            let key = (x + dx as u16, ny as u16);
            let s0 = flat.partition_point(|e| e.0 < key);
            let s1 = flat.partition_point(|e| e.0 <= key);
            for &(_, j) in &flat[s0..s1] {
                let (a, b) = (find(&mut parent, i as u32), find(&mut parent, j));
                if a != b {
                    parent[a.max(b) as usize] = a.min(b);
                }
            }
        }
    }
    let roots: Vec<u32> = (0..cells.len() as u32)
        .map(|c| find(&mut parent, c))
        .collect();
    let mut order: Vec<u32> = roots.clone();
    order.sort_unstable();
    order.dedup();
    let comp_of = |cell: usize| order.binary_search(&roots[cell]).unwrap_or(0);
    let mut subs: Vec<SubNet> = vec![SubNet::default(); order.len()];
    // The pins: the part of the cell of the pin; a pin whose cell is no guide cell of its layer
    // takes the nearest cell of the clip.
    for (k, t) in n.terminals.iter().enumerate() {
        let Some(&(cx, cy)) = n.guide.term_cell.get(k) else {
            continue;
        };
        if cx < lo.0 || cx > hi.0 || cy < lo.1 || cy > hi.1 {
            continue;
        }
        let cell = index((t.layer, cx, cy)).or_else(|| {
            (0..cells.len()).min_by_key(|&i| {
                let c = cells[i];
                (
                    u32::from(c.1.abs_diff(cx)) + u32::from(c.2.abs_diff(cy)),
                    c.0.abs_diff(t.layer),
                    i,
                )
            })
        });
        if let Some(i) = cell {
            subs[comp_of(i)].terms.push((t.layer, t.at, Some(k as u32)));
        }
    }
    // The points on the edge: each belongs to the part whose guide cell is nearest to it (the
    // distance of the cell to the point, plus the layers between), the first on a tie.
    for &(l, at) in n.edge {
        let near = |c: &(u8, u16, u16)| {
            let (x, y) = (usize::from(c.1), usize::from(c.2));
            let dx = (i64::from(kit.xs[x]) - i64::from(at.x))
                .max(i64::from(at.x) - i64::from(kit.xs[x + 1]))
                .max(0);
            let dy = (i64::from(kit.ys[y]) - i64::from(at.y))
                .max(i64::from(at.y) - i64::from(kit.ys[y + 1]))
                .max(0);
            dx * dx + dy * dy + i64::from(c.0.abs_diff(l))
        };
        if let Some(i) = (0..cells.len()).min_by_key(|&i| (near(&cells[i]), i)) {
            subs[comp_of(i)].terms.push((l, at, None));
        }
    }
    let mut out = Vec::new();
    for mut s in subs {
        // The pins by index, then the points of the edge by layer and place.
        s.terms
            .sort_by_key(|t| (t.2.is_none(), t.2, t.0, t.1.x, t.1.y));
        s.terms.dedup();
        if s.terms.len() >= 2 {
            out.push(s);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use sc_core::geom::{Point, Rect};
    use sc_db::library::{Direction, Layer, LayerKind, LayerRules};
    use sc_drc::Tech;

    use super::super::graph::{Kit, LayerInfo, PairVia};
    use super::super::strategy::{TABLE, clips};
    use super::{ClipMap, NetIn, SubNet, TaMetal, members, sub_nets};
    use crate::detailed::Terminal;
    use crate::detailed::prep::NetGuide;
    use crate::detailed::repair::RWin;
    use crate::ta::TaWire;

    const SIDE: usize = 21;

    fn tech() -> Tech {
        let l = |name: &str, kind, direction| Layer {
            name: name.to_owned(),
            kind,
            direction,
            pitch: Point { x: 200, y: 200 },
            offset: Point { x: 0, y: 0 },
            width: 100,
            r_kohm_per_um: None,
            c_ff_per_um: None,
            via_r_kohm: None,
        };
        let layers = vec![
            l("m1", LayerKind::Routing, Some(Direction::Horizontal)),
            l("v1", LayerKind::Cut, None),
            l("m2", LayerKind::Routing, Some(Direction::Vertical)),
            l("v2", LayerKind::Cut, None),
            l("m3", LayerKind::Routing, Some(Direction::Horizontal)),
        ];
        Tech::new(&layers, &vec![LayerRules::default(); 5], 1000, 1).0
    }

    fn bounds() -> Vec<i32> {
        (0..=SIDE as i32).map(|k| k * 2000).collect()
    }

    fn kit<'a>(t: &'a Tech, xs: &'a [i32]) -> Kit<'a> {
        let tracks: Vec<i32> = (0..SIDE as i32 * 10).map(|k| 100 + k * 200).collect();
        let info = |lib, horizontal| LayerInfo {
            lib,
            horizontal,
            width: 100,
            tracks: tracks.clone(),
            need: 0,
            along_pitch: 200,
            layer_pitch: 200,
            wrong_way: false,
        };
        let pad = Rect {
            lo: Point { x: -50, y: -50 },
            hi: Point { x: 50, y: 50 },
        };
        Kit {
            layers: vec![info(0, true), info(2, false), info(4, true)],
            pairs: vec![
                PairVia {
                    via: 0,
                    cut_lib: 1,
                    bottom: pad,
                    cut: pad,
                    top: pad,
                },
                PairVia {
                    via: 1,
                    cut_lib: 3,
                    bottom: pad,
                    cut: pad,
                    top: pad,
                },
            ],
            xs,
            ys: xs,
            pitch: 200,
            tech: t,
            ends: false,
            hops: false,
            extent: 0,
        }
    }

    /// The clips of row 0 over the grid with the colours of the repair.
    fn wins(k: &Kit<'_>) -> Vec<RWin> {
        let list = clips(&TABLE[0], SIDE, SIDE);
        let rows = list.iter().take_while(|c| c.0.0 == 0).count();
        let mut out: Vec<RWin> = list
            .iter()
            .enumerate()
            .map(|(i, &((x0, y0), (x1, y1)))| RWin {
                lo: (x0 as u16, y0 as u16),
                hi: (x1 as u16, y1 as u16),
                rect: Rect {
                    lo: Point {
                        x: k.xs[x0],
                        y: k.ys[y0],
                    },
                    hi: Point {
                        x: k.xs[x1 + 1],
                        y: k.ys[y1 + 1],
                    },
                },
                colour: (((i / rows) % 2) * 2 + (i % rows) % 2) as u32,
                viols: Vec::new(),
            })
            .collect();
        out.sort_by_key(|w| (w.lo.1, w.lo.0));
        out
    }

    fn pin(x: i32, y: i32) -> Terminal {
        Terminal {
            at: Point { x, y },
            layer: 0,
            via: None,
        }
    }

    /// A guide of layer 0 cells and the cells of the pins.
    fn guide(cells: &[(u8, u16, u16)], pins: &[Terminal]) -> NetGuide {
        let mut cells = cells.to_vec();
        let term_cell: Vec<(u16, u16)> = pins
            .iter()
            .map(|t| ((t.at.x / 2000) as u16, (t.at.y / 2000) as u16))
            .collect();
        cells.extend(term_cell.iter().map(|&(x, y)| (0, x, y)));
        cells.sort_unstable();
        cells.dedup();
        NetGuide {
            cells,
            term_cell,
            ..NetGuide::default()
        }
    }

    fn row(y: u16, x0: u16, x1: u16) -> Vec<(u8, u16, u16)> {
        (x0..=x1).map(|x| (0, x, y)).collect()
    }

    fn subs(
        k: &Kit<'_>,
        g: &NetGuide,
        pins: &[Terminal],
        edge: &[(u8, Point)],
        at: (u16, u16),
    ) -> Vec<SubNet> {
        let w = wins(k);
        let n = NetIn {
            guide: g,
            terminals: pins,
            edge,
        };
        let clip = w.iter().position(|c| c.lo == at).unwrap();
        sub_nets(k, &n, &w[clip])
    }

    fn ta(layer: u8, track: i32, lo: i32, hi: i32) -> TaWire {
        TaWire {
            net: 0,
            layer,
            track,
            lo,
            hi,
        }
    }

    #[test]
    fn a_pin_and_the_edge_point_of_a_wire_are_the_terminals_of_one_sub_net() {
        let (t, xs) = (tech(), bounds());
        let k = kit(&t, &xs);
        let pins = [pin(3100, 7100)];
        let g = guide(&row(3, 0, 13), &pins);
        let edge = [(0, Point { x: 14000, y: 7100 })];
        let s = subs(&k, &g, &pins, &edge, (0, 0));
        assert_eq!(s.len(), 1);
        assert_eq!(
            s[0].terms,
            [
                (0, Point { x: 3100, y: 7100 }, Some(0)),
                (0, Point { x: 14000, y: 7100 }, None)
            ]
        );
    }

    #[test]
    fn a_net_that_passes_through_a_clip_gets_the_points_of_its_two_edges() {
        let (t, xs) = (tech(), bounds());
        let k = kit(&t, &xs);
        let pins = [pin(3100, 7100), pin(41100, 7100)];
        let g = guide(&row(3, 0, 20), &pins);
        let edge = [
            (0, Point { x: 14000, y: 7100 }),
            (0, Point { x: 28000, y: 7100 }),
        ];
        let s = subs(&k, &g, &pins, &edge, (7, 0));
        assert_eq!(s.len(), 1);
        assert_eq!(s[0].terms.len(), 2);
        assert_eq!(s[0].terms[0].1, Point { x: 14000, y: 7100 });
        assert_eq!(s[0].terms[1].1, Point { x: 28000, y: 7100 });
    }

    #[test]
    fn an_edge_point_belongs_to_the_part_of_the_guide_nearest_to_it() {
        let (t, xs) = (tech(), bounds());
        let k = kit(&t, &xs);
        let pins = [
            pin(1100, 3100),
            pin(5100, 3100),
            pin(1100, 11100),
            pin(5100, 11100),
        ];
        let mut cells = row(1, 0, 2);
        cells.extend(row(5, 0, 6));
        let g = guide(&cells, &pins);
        // The point is at the east edge of the clip, on the row of the upper part.
        let edge = [(0, Point { x: 14000, y: 11500 })];
        let s = subs(&k, &g, &pins, &edge, (0, 0));
        assert_eq!(s.len(), 2, "{s:?}");
        assert_eq!(s[0].terms.len(), 2);
        assert_eq!(s[1].terms.len(), 3);
        assert_eq!(s[1].terms[2], (0, Point { x: 14000, y: 11500 }, None));
    }

    fn metal(k: &Kit<'_>, wires: &[TaWire]) -> TaMetal {
        TaMetal::new(k, wires)
    }

    #[test]
    fn a_wire_that_crosses_an_edge_of_a_clip_gives_the_point_on_its_track() {
        let (t, xs) = (tech(), bounds());
        let k = kit(&t, &xs);
        let w = wins(&k);
        let first = w.iter().find(|c| c.lo == (0, 0)).unwrap();
        // Clip (0, 0) is columns 0 to 6 and rows 0 to 6: x to 14000, y to 14000.
        let m = metal(
            &k,
            &[
                // Crosses the east edge on row 3.
                ta(0, 7100, 3100, 30100),
                // Ends on the edge: the point is there too.
                ta(0, 9100, 3100, 14000),
                // Starts on the edge: no point, it does not cross it into the clip.
                ta(0, 11100, 14000, 30100),
                // Inside.
                ta(0, 5100, 3100, 9100),
                // The dummy of one DBU.
                ta(0, 13100, 13999, 14000),
                // A track of another row.
                ta(0, 15100, 3100, 30100),
                // A vertical wire across the north edge.
                ta(1, 3100, 9100, 20100),
            ],
        );
        let p = m.edge_points(&k, first);
        assert_eq!(
            p,
            [
                (0, 0, Point { x: 14000, y: 7100 }),
                (0, 0, Point { x: 14000, y: 9100 }),
                (0, 1, Point { x: 3100, y: 14000 }),
            ]
        );
        // The clip to the east has the other ends: the first wire enters at its west edge.
        let east = w.iter().find(|c| c.lo == (7, 0)).unwrap();
        let q = m.edge_points(&k, east);
        assert!(q.contains(&(0, 0, Point { x: 14000, y: 7100 })));
        assert!(q.contains(&(0, 0, Point { x: 28000, y: 7100 })));
        // The wire that starts on the west edge gives no point there.
        assert!(!q.contains(&(0, 0, Point { x: 14000, y: 11100 })));
    }

    #[test]
    fn a_clip_reads_the_wires_of_the_clips_that_have_not_run_and_cuts_them_at_the_boundary() {
        let (t, xs) = (tech(), bounds());
        let k = kit(&t, &xs);
        let w = wins(&k);
        let map = ClipMap::new(&w);
        // One wire from the first clip (colour 0) through the east neighbour (colour 2) and on.
        let m = metal(&k, &[ta(0, 7100, 3100, 40100)]);
        let reach = |c: (u16, u16), colour_of_me: usize| {
            let me = map.clip_at(c.0, c.1).unwrap();
            assert_eq!(w[me].colour as usize, colour_of_me);
            let q = Rect {
                lo: Point { x: 0, y: 0 },
                hi: Point { x: 50000, y: 50000 },
            };
            m.pieces(&k, &map, me, q)
        };
        // Clip (0, 0) is colour 0: its own part is gone, the rest stays whole.
        let a = reach((0, 0), 0);
        assert_eq!(a.len(), 1);
        assert_eq!(a[0].1.a, Point { x: 14000, y: 7100 });
        assert_eq!(a[0].1.b, Point { x: 40100, y: 7100 });
        // Clip (7, 0) is colour 2: the clips on both sides have a lower colour and have run.
        assert_eq!(reach((7, 0), 2), []);
        // Clip (14, 0) is colour 0: the wire stays in the clips of colour 0 and 2 before it.
        let c = reach((14, 0), 0);
        assert_eq!(c.len(), 1);
        assert_eq!(c[0].1.a, Point { x: 3100, y: 7100 });
        assert_eq!(c[0].1.b, Point { x: 28000, y: 7100 });
    }

    #[test]
    fn a_net_with_two_parts_in_a_clip_is_two_sub_nets_and_a_part_with_one_pin_is_none() {
        let (t, xs) = (tech(), bounds());
        let k = kit(&t, &xs);
        let pins = [
            pin(1100, 3100),
            pin(5100, 3100),
            pin(1100, 11100),
            pin(5100, 11100),
            pin(1100, 1100),
        ];
        let mut cells = row(1, 0, 2);
        cells.extend(row(5, 0, 2));
        let g = guide(&cells, &pins[..4]);
        let s = subs(&k, &g, &pins[..4], &[], (0, 0));
        assert_eq!(s.len(), 2, "{s:?}");
        assert_eq!(s[0].terms.len(), 2);
        assert_eq!(s[1].terms.len(), 2);
        // One pin alone in its part, no edge: no sub-net.
        let g = guide(&[], &pins[4..]);
        assert!(subs(&k, &g, &pins[4..], &[], (0, 0)).is_empty());
    }

    #[test]
    fn guide_cells_that_skip_a_layer_or_touch_at_a_corner_are_one_sub_net() {
        let (t, xs) = (tech(), bounds());
        let k = kit(&t, &xs);
        let low = pin(3100, 3100);
        let high = Terminal {
            layer: 2,
            ..pin(3500, 3500)
        };
        let pins = [low, high];
        // Layer 0 and layer 2 in one cell, nothing on layer 1 between them.
        let g = NetGuide {
            cells: vec![(0, 1, 1), (2, 1, 1)],
            term_cell: vec![(1, 1), (1, 1)],
            ..NetGuide::default()
        };
        let s = subs(&k, &g, &pins, &[], (0, 0));
        assert_eq!(s.len(), 1, "{s:?}");
        assert_eq!(s[0].terms.len(), 2);
        // Cells that meet only at a corner, on different layers, are one part as well.
        let far = Terminal {
            layer: 2,
            ..pin(5100, 5100)
        };
        let pins = [low, far];
        let g = NetGuide {
            cells: vec![(0, 1, 1), (2, 2, 2)],
            term_cell: vec![(1, 1), (2, 2)],
            ..NetGuide::default()
        };
        let s = subs(&k, &g, &pins, &[], (0, 0));
        assert_eq!(s.len(), 1, "{s:?}");
        assert_eq!(s[0].terms.len(), 2);
    }

    #[test]
    fn the_members_of_a_clip_are_the_nets_with_a_cell_or_a_pin_in_it_by_net() {
        let (t, xs) = (tech(), bounds());
        let k = kit(&t, &xs);
        let w = wins(&k);
        let map = ClipMap::new(&w);
        let guides = vec![
            guide(&row(3, 0, 13), &[pin(3100, 7100)]),
            guide(&row(16, 14, 20), &[pin(29100, 33100)]),
            guide(&row(3, 6, 8), &[]),
        ];
        let m = members(&guides, &map, w.len());
        let clip = |x: u16, y: u16| map.clip_at(x, y).unwrap();
        assert_eq!(m[clip(0, 0)], [0, 2]);
        assert_eq!(m[clip(7, 0)], [0, 2]);
        assert_eq!(m[clip(14, 14)], [1]);
        assert_eq!(m[clip(14, 0)].len(), 0);
    }
}
