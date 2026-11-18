//! Row 0 of the repair: the first pass, as `TritonRoute` makes it (`FlexDR_init.cpp`,
//! `FlexDR.cpp` in `OpenROAD` at the pinned commit; `docs/references.toml` key `openroad-drt-dr`).
//!
//! The die is tiled in clips of row 0 of the table and every clip is routed, the clips of a
//! colour at once. A clip takes every net that has a guide cell in it or a pin in it. The guide
//! cells of a net in the clip fall into connected parts (cells that touch on a layer, and the
//! cells above each other), and each part is a sub-net: its terminals are the pins in it and the
//! points where its guide leaves the clip. A part with fewer than two terminals is not routed.
//!
//! **Points on the clip edge.** The reference takes them from track assignment, which this
//! router does not have yet. Here a guide that crosses the edge gives one point per crossing. The
//! neighbour of a lower colour has run: where its metal of the net ends on the edge, the point is
//! fixed, and where it does not, the net has no point there. The neighbour of a higher colour
//! has not run: the point is free, chosen by the search among the tracks of the guide row at the
//! edge (priced by the distance from the mean of the pins of the net), and the neighbour reads
//! its metal as a fixed point. The order of the colours is fixed, so the points are the same at
//! any thread count.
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

use sc_core::geom::Point;

use super::graph::Kit;
use super::prep::NetGuide;
use super::repair::RWin;
use super::{DetailedInput, RoutedVia, RoutedWire, Terminal};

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

    /// The colour of the clip that holds `GCell` (`x`, `y`).
    fn colour_at(&self, x: u16, y: u16) -> Option<u32> {
        self.clip_at(x, y).map(|i| self.colour[i])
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

/// A point on a clip edge that the search of a clip chooses: the tracks of a guide panel at the
/// edge.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Free {
    /// The layer.
    pub layer: u8,
    /// The coordinate of the edge along the layer.
    pub edge: i32,
    /// The panel across the layer, half open.
    pub lo: i32,
    pub hi: i32,
}

/// One part of a net in a clip.
#[derive(Clone, Debug, Default)]
pub(super) struct SubNet {
    /// The terminals with a fixed point: layer, point, the pin when it is one.
    pub terms: Vec<(u8, Point, Option<u32>)>,
    /// The points of the edge the search chooses.
    pub frees: Vec<Free>,
}

/// What a net brings to a clip.
pub(super) struct NetIn<'a> {
    pub guide: &'a NetGuide,
    /// The terminals now.
    pub terminals: &'a [Terminal],
    /// The metal of the net now.
    pub wires: &'a [RoutedWire],
    pub vias: &'a [RoutedVia],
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
pub(super) fn sub_nets(
    kit: &Kit<'_>,
    input: &DetailedInput,
    n: &NetIn<'_>,
    win: &RWin,
    map: &ClipMap,
) -> Vec<SubNet> {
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
    // The points on the edge: where a guide cell of the clip has a neighbour on the same layer
    // outside it, along the direction of the layer.
    let has = |c: (u8, u16, u16)| all.binary_search(&c).is_ok();
    for (i, &(l, x, y)) in cells.iter().enumerate() {
        let horizontal = kit.layers[usize::from(l)].horizontal;
        // (neighbour column, neighbour row, edge coordinate, panel)
        let mut crossings: Vec<(u16, u16, i32, (i32, i32))> = Vec::new();
        if horizontal {
            let panel = (kit.ys[usize::from(y)], kit.ys[usize::from(y) + 1]);
            if x == hi.0 && has((l, x + 1, y)) {
                crossings.push((x + 1, y, kit.xs[usize::from(x) + 1], panel));
            }
            if x == lo.0 && x > 0 && has((l, x - 1, y)) {
                crossings.push((x - 1, y, kit.xs[usize::from(x)], panel));
            }
        } else {
            let panel = (kit.xs[usize::from(x)], kit.xs[usize::from(x) + 1]);
            if y == hi.1 && has((l, x, y + 1)) {
                crossings.push((x, y + 1, kit.ys[usize::from(y) + 1], panel));
            }
            if y == lo.1 && y > 0 && has((l, x, y - 1)) {
                crossings.push((x, y - 1, kit.ys[usize::from(y)], panel));
            }
        }
        for (nx, ny, edge, (a, b)) in crossings {
            let Some(other) = map.colour_at(nx, ny) else {
                continue;
            };
            let sub = &mut subs[comp_of(i)];
            if other < win.colour {
                // The neighbour has run: the net is at the edge where its metal ends there.
                let at = ends_at(kit, input, n, l, horizontal, edge, (a, b));
                sub.terms.extend(at.into_iter().map(|p| (l, p, None)));
            } else {
                sub.frees.push(Free {
                    layer: l,
                    edge,
                    lo: a,
                    hi: b,
                });
            }
        }
    }
    let mut out = Vec::new();
    for mut s in subs {
        // The pins by index, then the fixed points of the edge by layer and place.
        s.terms
            .sort_by_key(|t| (t.2.is_none(), t.2, t.0, t.1.x, t.1.y));
        s.terms.dedup();
        s.frees.sort_by_key(|f| (f.layer, f.edge, f.lo));
        s.frees.dedup();
        if s.terms.len() + s.frees.len() >= 2 {
            out.push(s);
        }
    }
    out
}

/// The points on the edge `edge` of layer `l`, in the panel `lo..hi`, where metal of the net
/// ends: the end of a wire on the layer, or the origin of a via that has a pad on it.
fn ends_at(
    kit: &Kit<'_>,
    input: &DetailedInput,
    n: &NetIn<'_>,
    l: u8,
    horizontal: bool,
    edge: i32,
    (lo, hi): (i32, i32),
) -> Vec<Point> {
    let along = |p: Point| if horizontal { p.x } else { p.y };
    let across = |p: Point| if horizontal { p.y } else { p.x };
    let mut out: Vec<Point> = Vec::new();
    for w in n.wires.iter().filter(|w| w.layer == l && w.a != w.b) {
        for p in [w.a, w.b] {
            if along(p) == edge && across(p) >= lo && across(p) < hi {
                out.push(p);
            }
        }
    }
    let lib = kit.layers[usize::from(l)].lib;
    for v in n.vias {
        let via = &input.vias[v.via as usize];
        if (via.bottom == lib || via.top == lib)
            && along(v.at) == edge
            && across(v.at) >= lo
            && across(v.at) < hi
        {
            out.push(v.at);
        }
    }
    out.sort_unstable_by_key(|p| (p.x, p.y));
    out.dedup();
    out
}

#[cfg(test)]
mod tests {
    use sc_core::geom::{Point, Rect};
    use sc_db::library::{Direction, Layer, LayerKind, LayerRules};
    use sc_drc::Tech;

    use super::super::graph::{Kit, LayerInfo, PairVia, WrongWay};
    use super::super::strategy::{TABLE, clips};
    use super::{ClipMap, NetIn, SubNet, members, sub_nets};
    use crate::detailed::prep::NetGuide;
    use crate::detailed::repair::RWin;
    use crate::detailed::{DetailedInput, RoutedWire, Terminal};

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
            ww: WrongWay::default(),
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
            term_alts: vec![0; pins.len()],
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
        wires: &[RoutedWire],
        at: (u16, u16),
    ) -> Vec<SubNet> {
        let w = wins(k);
        let map = ClipMap::new(&w);
        let n = NetIn {
            guide: g,
            terminals: pins,
            wires,
            vias: &[],
        };
        let clip = w.iter().position(|c| c.lo == at).unwrap();
        sub_nets(k, &DetailedInput::default(), &n, &w[clip], &map)
    }

    #[test]
    fn a_pin_and_a_guide_that_leaves_to_a_clip_not_yet_run_give_a_pin_and_a_free_point() {
        let (t, xs) = (tech(), bounds());
        let k = kit(&t, &xs);
        let pins = [pin(3100, 7100)];
        let g = guide(&row(3, 0, 13), &pins);
        // The first clip has the colour 0; its east neighbour has colour 2.
        let s = subs(&k, &g, &pins, &[], (0, 0));
        assert_eq!(s.len(), 1);
        assert_eq!(s[0].terms, [(0, Point { x: 3100, y: 7100 }, Some(0))]);
        assert_eq!(s[0].frees.len(), 1);
        let f = &s[0].frees[0];
        assert_eq!((f.layer, f.edge, f.lo, f.hi), (0, 14000, 6000, 8000));
    }

    #[test]
    fn a_net_that_passes_through_a_clip_gets_the_points_where_the_neighbours_ended() {
        let (t, xs) = (tech(), bounds());
        let k = kit(&t, &xs);
        let pins = [pin(3100, 7100), pin(41100, 7100)];
        let g = guide(&row(3, 0, 20), &pins);
        let w = wins(&k);
        let mid = w.iter().find(|c| c.lo == (7, 0)).unwrap();
        assert_eq!(mid.colour, 2);
        let wires = [
            RoutedWire {
                layer: 0,
                a: Point { x: 3100, y: 7100 },
                b: Point { x: 14000, y: 7100 },
            },
            RoutedWire {
                layer: 0,
                a: Point { x: 28000, y: 7100 },
                b: Point { x: 41100, y: 7100 },
            },
        ];
        let s = subs(&k, &g, &pins, &wires, (7, 0));
        assert_eq!(s.len(), 1);
        assert_eq!(
            s[0].terms,
            [
                (0, Point { x: 14000, y: 7100 }, None),
                (0, Point { x: 28000, y: 7100 }, None)
            ]
        );
        assert_eq!(s[0].frees.len(), 0);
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
            term_alts: vec![0; 2],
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
            term_alts: vec![0; 2],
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
