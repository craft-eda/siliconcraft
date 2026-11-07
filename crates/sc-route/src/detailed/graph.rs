//! The graph of one window: the sparse grid of Dr. CU (G. Chen, C.-W. Pui, H. Li, E. F. Y. Young,
//! IEEE TCAD 2020, doi 10.1109/TCAD.2019.2927542, section III-C) built once per window and shared
//! by its nets, and the conflict marks of section III-A on its steps and via sites.
//!
//! **Nodes.** Per routing layer the kept tracks (*lines*) crossed with the *coordinates*: the
//! kept tracks of the two neighbouring layers and the two window edges along the layer. A track
//! is kept when some net of the window has a guide (with the margin) in its `GCell` row or column
//! on that layer, or a terminal needs it, so memory follows the tracks in use. A node is an index
//! into a dense range local to the window, `base + line * coords + coord`; nothing is sized by
//! the design. A point of a terminal that is not such a crossing is an *extra* node with an
//! explicit edge list: on a line between two coordinates it connects along the line, off every
//! line it connects by a wrong-way stub to the nearest lines above and below, and it connects by
//! a via to the layers above and below when it lies on a line there. So off-track access points
//! are ordinary nodes.
//!
//! **Marks.** Per step along a line and per via site, the owner of what is too close: nobody,
//! one net (its own wires and pins are no conflict to it), or several. Short and spacing have one
//! mark each. Marks are only added in the first pass, so the rule is a pure function of the set
//! of shapes and does not depend on their order.
//!
//! **Memory.** 16 bytes per node for the marks and 16 per line and coordinate for the tables,
//! plus the search state per node and min-area state.

#![allow(
    clippy::many_single_char_names,
    clippy::similar_names,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_possible_wrap,
    reason = "the notation of the graph: layers, lines, coordinates, states; indexes below 2^31 inside one window"
)]

use sc_core::geom::{Point, Rect};
use sc_drc::Tech;

/// The most search states of a window: node indexes of a search stay below 2^31, and the arrays
/// of a window stay small enough to allocate per thread.
const MAX_STATES: u64 = 1 << 30;
/// No line or coordinate.
pub(super) const NONE: u32 = u32::MAX;
/// No owner.
pub(super) const EMPTY: u32 = u32::MAX;
/// More than one owner, or an owner that conflicts with every net.
pub(super) const MANY: u32 = u32::MAX - 1;

/// The via of a layer pair as rectangles about its origin.
#[derive(Clone, Copy, Debug)]
pub(crate) struct PairVia {
    /// The index into the vias of the input.
    pub via: u32,
    /// The cut layer, by library index.
    pub cut_lib: u16,
    /// The pad on the lower layer.
    pub bottom: Rect,
    /// The bounding box of the cuts.
    pub cut: Rect,
    /// The pad on the upper layer.
    pub top: Rect,
}

/// The rules the marks read, per layer of the range.
#[derive(Clone, Debug)]
pub(super) struct LayerInfo {
    /// The library index.
    pub lib: u16,
    /// True for horizontal wires.
    pub horizontal: bool,
    /// The wire width.
    pub width: i32,
    /// The tracks across the wires.
    pub tracks: Vec<i32>,
    /// The length of wire from a via centre that meets the minimum area with the pad, or 0.
    pub need: i32,
    /// The smallest track pitch along the wires (of the neighbouring layers).
    pub along_pitch: i32,
}

/// The whole-design tables a window reads.
#[derive(Clone, Debug)]
pub(super) struct Kit<'a> {
    /// The layers of the range.
    pub layers: Vec<LayerInfo>,
    /// The via of each pair of neighbouring layers.
    pub pairs: Vec<PairVia>,
    /// The `GCell` boundaries.
    pub xs: &'a [i32],
    /// The `GCell` boundaries.
    pub ys: &'a [i32],
    /// The units per DBU: a position is `coordinate * 16 / pitch`.
    pub pitch: i64,
    /// The rules.
    pub tech: &'a Tech,
}

impl Kit<'_> {
    /// The cost position of a coordinate: costs are differences of these, so that they add up
    /// exactly along a line and the heuristic stays exact.
    #[inline]
    pub fn pos(&self, v: i32) -> i64 {
        (i64::from(v) * 16).div_euclid(self.pitch)
    }
}

/// One layer of the window graph.
#[derive(Clone, Debug, Default)]
pub(super) struct Grid {
    /// The kept tracks across the wires.
    pub lines: Vec<i32>,
    /// The coordinates along the wires.
    pub coords: Vec<i32>,
    /// The cost position of each line and coordinate.
    pub pos_line: Vec<i64>,
    /// The cost position of each coordinate.
    pub pos_coord: Vec<i64>,
    /// The `GCell` inside the window of each line and coordinate.
    pub cell_line: Vec<u16>,
    /// The `GCell` inside the window of each coordinate.
    pub cell_coord: Vec<u16>,
    /// Per coordinate the line of the layer above at it, or `NONE`.
    pub up_line: Vec<u32>,
    /// Per line the coordinate of the layer above at it, or `NONE`.
    pub up_coord: Vec<u32>,
    /// Per coordinate the line of the layer below at it, or `NONE`.
    pub dn_line: Vec<u32>,
    /// Per line the coordinate of the layer below at it, or `NONE`.
    pub dn_coord: Vec<u32>,
    /// The first node.
    pub base: u32,
    /// The first search state.
    pub base_state: u32,
    /// The minimum-area states per node.
    pub k: u32,
    /// The length of wire one state stands for.
    pub q: i32,
    /// The length of wire the rule needs from a via centre.
    pub need: i32,
}

impl Grid {
    /// The nodes of this layer.
    #[inline]
    pub fn nodes(&self) -> usize {
        self.lines.len() * self.coords.len()
    }

    /// The node at a line and coordinate.
    #[inline]
    pub fn node(&self, i: u32, c: u32) -> u32 {
        self.base + i * self.coords.len() as u32 + c
    }
}

/// A node outside the grids.
#[derive(Clone, Debug, Default)]
pub(super) struct Extra {
    /// The layer.
    pub layer: u8,
    /// The point.
    pub at: Point,
    /// The edges: other node and cost, sorted by node.
    pub edges: Vec<(u32, u32)>,
}

/// The conflict marks of one window.
#[derive(Clone, Debug, Default)]
pub(super) struct Marks {
    pub wire_short: Vec<u32>,
    pub wire_space: Vec<u32>,
    pub via_short: Vec<u32>,
    pub via_space: Vec<u32>,
}

#[inline]
fn add(m: &mut u32, owner: u32) {
    *m = if *m == EMPTY || *m == owner {
        owner
    } else {
        MANY
    };
}

/// The graph of one window, the same for all its nets.
#[derive(Clone, Debug, Default)]
pub(super) struct WindowGraph {
    /// Per layer.
    pub grids: Vec<Grid>,
    /// The extra nodes, after every grid node.
    pub extras: Vec<Extra>,
    /// The first extra node.
    pub first_extra: u32,
    /// The first search state of the extra nodes.
    pub first_extra_state: u32,
    /// The grid nodes with extra neighbours, sorted, and the extra of each.
    pub links: Vec<(u32, u32)>,
    /// One bit per grid node: it has an entry in `links`.
    pub linked: Vec<u64>,
    /// Columns and rows of the window.
    pub size: (usize, usize),
    /// The conflict marks.
    pub marks: Marks,
    /// More search states than a window may have: nothing else of the graph is usable.
    pub too_large: bool,
}

/// What the build asks of a layer.
#[derive(Clone, Debug, Default)]
pub(super) struct LayerUse {
    /// One flag per `GCell` row (horizontal layer) or column (vertical layer) of the window.
    pub used: Vec<bool>,
    /// Tracks that must stay.
    pub forced: Vec<i32>,
}

fn nearest(sorted: &[i32], v: i32) -> u32 {
    sorted.partition_point(|&x| x < v) as u32
}

fn cell_in(bounds: &[i32], v: i32) -> usize {
    bounds.partition_point(|&b| b <= v).saturating_sub(1)
}

impl WindowGraph {
    /// The graph of the window `rect` over the columns and rows `lo_cell`, `size`, from what its
    /// nets use.
    #[allow(clippy::too_many_lines, reason = "the tables of each layer in order")]
    pub fn build(
        kit: &Kit<'_>,
        rect: Rect,
        lo_cell: (u16, u16),
        size: (usize, usize),
        uses: &[LayerUse],
    ) -> WindowGraph {
        let n = kit.layers.len();
        let mut grids: Vec<Grid> = Vec::with_capacity(n);
        for (l, info) in kit.layers.iter().enumerate() {
            let (lo, hi) = if info.horizontal {
                (rect.lo.y, rect.hi.y)
            } else {
                (rect.lo.x, rect.hi.x)
            };
            let (bounds, first) = if info.horizontal {
                (kit.ys, lo_cell.1)
            } else {
                (kit.xs, lo_cell.0)
            };
            let start = nearest(&info.tracks, lo) as usize;
            let end = nearest(&info.tracks, hi) as usize;
            let u = &uses[l];
            let mut lines: Vec<i32> = info.tracks[start..end]
                .iter()
                .copied()
                .filter(|&t| {
                    let c = cell_in(bounds, t).saturating_sub(usize::from(first));
                    u.used.get(c).copied().unwrap_or(false)
                })
                .collect();
            lines.extend(u.forced.iter().copied());
            lines.sort_unstable();
            lines.dedup();
            grids.push(Grid {
                lines,
                ..Grid::default()
            });
        }
        let (mut base, mut state) = (0u64, 0u64);
        for l in 0..n {
            let info = &kit.layers[l];
            let (lo, hi) = if info.horizontal {
                (rect.lo.x, rect.hi.x)
            } else {
                (rect.lo.y, rect.hi.y)
            };
            let mut coords = vec![lo, hi];
            if l > 0 {
                coords.extend(grids[l - 1].lines.iter().copied());
            }
            if l + 1 < n {
                coords.extend(grids[l + 1].lines.iter().copied());
            }
            coords.sort_unstable();
            coords.dedup();
            let (bounds, first) = if info.horizontal {
                (kit.xs, lo_cell.0)
            } else {
                (kit.ys, lo_cell.1)
            };
            let (n_coord, n_line) = if info.horizontal {
                (size.0, size.1)
            } else {
                (size.1, size.0)
            };
            let cells = |vals: &[i32], bs: &[i32], f: u16, n: usize| -> Vec<u16> {
                vals.iter()
                    .map(|&v| {
                        cell_in(bs, v)
                            .saturating_sub(usize::from(f))
                            .min(n.saturating_sub(1)) as u16
                    })
                    .collect()
            };
            let (lb, lf) = if info.horizontal {
                (kit.ys, lo_cell.1)
            } else {
                (kit.xs, lo_cell.0)
            };
            let g = &mut grids[l];
            g.cell_coord = cells(&coords, bounds, first, n_coord);
            g.cell_line = cells(&g.lines, lb, lf, n_line);
            g.pos_coord = coords.iter().map(|&v| kit.pos(v)).collect();
            g.pos_line = g.lines.iter().map(|&v| kit.pos(v)).collect();
            g.coords = coords;
            g.base = base as u32;
            g.base_state = state as u32;
            g.need = info.need;
            if info.need > 0 {
                let steps = (info.need + info.along_pitch.max(1) - 1) / info.along_pitch.max(1);
                let states = steps.clamp(1, 6);
                g.k = states as u32 + 1;
                g.q = (info.need / states).max(1);
            } else {
                g.k = 1;
                g.q = 1;
            }
            base += g.nodes() as u64;
            state += g.nodes() as u64 * u64::from(g.k);
        }
        for l in 0..n {
            let find = |s: &[i32], v: i32| s.binary_search(&v).map_or(NONE, |i| i as u32);
            let (mut ul, mut uc, mut dl, mut dc) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
            if l + 1 < n {
                let up = &grids[l + 1];
                ul = grids[l]
                    .coords
                    .iter()
                    .map(|&v| find(&up.lines, v))
                    .collect();
                uc = grids[l]
                    .lines
                    .iter()
                    .map(|&v| find(&up.coords, v))
                    .collect();
            }
            if l > 0 {
                let dn = &grids[l - 1];
                dl = grids[l]
                    .coords
                    .iter()
                    .map(|&v| find(&dn.lines, v))
                    .collect();
                dc = grids[l]
                    .lines
                    .iter()
                    .map(|&v| find(&dn.coords, v))
                    .collect();
            }
            let g = &mut grids[l];
            (g.up_line, g.up_coord, g.dn_line, g.dn_coord) = (ul, uc, dl, dc);
        }
        if state > MAX_STATES {
            return WindowGraph {
                too_large: true,
                ..WindowGraph::default()
            };
        }
        let nodes = base as usize;
        WindowGraph {
            grids,
            extras: Vec::new(),
            first_extra: base as u32,
            first_extra_state: state as u32,
            links: Vec::new(),
            linked: vec![0; nodes / 64 + 1],
            size,
            too_large: false,
            marks: Marks {
                wire_short: vec![EMPTY; nodes],
                wire_space: vec![EMPTY; nodes],
                via_short: vec![EMPTY; nodes],
                via_space: vec![EMPTY; nodes],
            },
        }
    }

    /// The layer of a grid node.
    #[inline]
    pub fn layer_of(&self, node: u32) -> usize {
        let mut l = self.grids.len() - 1;
        while self.grids[l].base > node {
            l -= 1;
        }
        l
    }

    /// The line and coordinate of a grid node on layer `l`.
    #[inline]
    pub fn split(&self, l: usize, node: u32) -> (u32, u32) {
        let g = &self.grids[l];
        let nc = g.coords.len() as u32;
        let d = node - g.base;
        (d / nc, d % nc)
    }

    /// The layer and point of any node.
    pub fn point_of(&self, kit: &Kit<'_>, node: u32) -> (u8, Point) {
        if node >= self.first_extra {
            let e = &self.extras[(node - self.first_extra) as usize];
            return (e.layer, e.at);
        }
        let l = self.layer_of(node);
        let (i, c) = self.split(l, node);
        let g = &self.grids[l];
        let (a, b) = (g.lines[i as usize], g.coords[c as usize]);
        let at = if kit.layers[l].horizontal {
            Point { x: b, y: a }
        } else {
            Point { x: a, y: b }
        };
        (l as u8, at)
    }

    fn make_extra(&mut self, layer: u8, at: Point) -> u32 {
        // Extras of one window are few; a repeat is found among those of its point.
        if let Some(k) = self
            .extras
            .iter()
            .position(|e| e.layer == layer && e.at == at)
        {
            return self.first_extra + k as u32;
        }
        self.extras.push(Extra {
            layer,
            at,
            edges: Vec::new(),
        });
        self.first_extra + (self.extras.len() - 1) as u32
    }

    fn link(&mut self, a: u32, b: u32, cost: u32) {
        for (from, to) in [(a, b), (b, a)] {
            if from >= self.first_extra {
                let e = &mut self.extras[(from - self.first_extra) as usize];
                if !e.edges.iter().any(|x| x.0 == to) {
                    e.edges.push((to, cost));
                }
            } else {
                self.linked[from as usize / 64] |= 1 << (from % 64);
                self.links.push((from, to));
            }
        }
    }

    /// The node of a point on a line of `l`: a crossing, an extra on the line, or `None` off
    /// every line.
    fn on_line(&mut self, kit: &Kit<'_>, l: usize, at: Point) -> Option<u32> {
        let info = &kit.layers[l];
        let (a, b) = if info.horizontal {
            (at.y, at.x)
        } else {
            (at.x, at.y)
        };
        let g = &self.grids[l];
        let i = g.lines.binary_search(&a).ok()? as u32;
        match g.coords.binary_search(&b) {
            Ok(c) => Some(g.node(i, c as u32)),
            Err(c) => {
                // Beyond the first or last coordinate (a shape past the edge) it has one neighbour.
                let near: Vec<(u32, i32)> = [c.checked_sub(1), Some(c)]
                    .into_iter()
                    .flatten()
                    .filter_map(|k| Some((g.node(i, k as u32), *g.coords.get(k)?)))
                    .collect();
                let e = self.make_extra(l as u8, at);
                let cost = |v: i32| (kit.pos(v) - kit.pos(b)).unsigned_abs() as u32;
                for (n, v) in near {
                    self.link(e, n, cost(v));
                }
                Some(e)
            }
        }
    }

    /// The node of a point of a terminal, made when it is no crossing. `None` when the layer
    /// has no line to connect it to.
    pub fn terminal(
        &mut self,
        kit: &Kit<'_>,
        l: usize,
        at: Point,
        via_cost: u32,
        wrong_way: u32,
    ) -> Option<u32> {
        let info = &kit.layers[l];
        let mut node = self.on_line(kit, l, at);
        if node.is_none() {
            // Off every line: a wrong-way stub to the nearest line on each side.
            let (a, b) = if info.horizontal {
                (at.y, at.x)
            } else {
                (at.x, at.y)
            };
            let lines = self.grids[l].lines.clone();
            let k = lines.partition_point(|&t| t < a);
            let e = self.make_extra(l as u8, at);
            for t in [k.checked_sub(1), Some(k)].into_iter().flatten() {
                let Some(&t) = lines.get(t) else { continue };
                let p = if info.horizontal {
                    Point { x: b, y: t }
                } else {
                    Point { x: t, y: b }
                };
                if let Some(n) = self.on_line(kit, l, p) {
                    let c = (kit.pos(t) - kit.pos(a)).unsigned_abs() as u32 + wrong_way;
                    self.link(e, n, c);
                }
            }
            node = Some(e);
        }
        let node = node?;
        if node >= self.first_extra {
            // A via to a line of the layers above and below.
            for o in [l.checked_sub(1), Some(l + 1)].into_iter().flatten() {
                if o >= self.grids.len() {
                    continue;
                }
                if let Some(n) = self.on_line(kit, o, at) {
                    self.link(node, n, via_cost);
                }
            }
        }
        Some(node)
    }

    /// Puts the links in their final order, once all terminals are in.
    pub fn finish_links(&mut self) {
        self.links.sort_unstable();
        self.links.dedup();
        for e in &mut self.extras {
            e.edges.sort_unstable();
        }
    }

    /// The entries of `links` of grid node `n`: (`n`, extra node).
    #[inline]
    pub fn links_of(&self, n: u32) -> &[(u32, u32)] {
        if self.linked[n as usize / 64] & (1 << (n % 64)) == 0 {
            return &[];
        }
        let s = self.links.partition_point(|x| x.0 < n);
        let e = self.links.partition_point(|x| x.0 <= n);
        &self.links[s..e]
    }

    /// Marks what metal `rect` on layer `l` of `owner` does to wires and vias around it.
    #[allow(clippy::too_many_lines, reason = "wire steps, then the two via pads")]
    pub fn mark_metal(&mut self, kit: &Kit<'_>, l: usize, rect: Rect, owner: u32) {
        let info = &kit.layers[l];
        let (rw, rh) = (rect.width(), rect.height());
        let (r_along, r_across) = if info.horizontal { (rw, rh) } else { (rh, rw) };
        let rmin = r_along.min(r_across);
        let (al, ah, bl, bh) = if info.horizontal {
            (rect.lo.y, rect.hi.y, rect.lo.x, rect.hi.x)
        } else {
            (rect.lo.x, rect.hi.x, rect.lo.y, rect.hi.y)
        };
        let lib = usize::from(info.lib);
        let w = i64::from(info.width);
        let hw = info.width / 2;
        let side = kit.tech.spacing(lib, w, rmin, r_along, true) as i32;
        let end = kit.tech.spacing(lib, w, rmin, 0, true) as i32;
        // Wire steps.
        {
            let g = &self.grids[l];
            let (nl, nc) = (g.lines.len(), g.coords.len());
            if nc >= 2 && nl > 0 {
                let i0 = g.lines.partition_point(|&t| t + hw + side <= al);
                let i1 = g.lines.partition_point(|&t| t - hw - side < ah);
                let c0 = g
                    .coords
                    .partition_point(|&v| v + hw + end <= bl)
                    .saturating_sub(1);
                let c1 = g.coords.partition_point(|&v| v - hw - end < bh).min(nc - 1);
                let base = g.base as usize;
                for i in i0..i1 {
                    let t = g.lines[i];
                    let short = t + hw >= al && t - hw <= ah;
                    let row = base + i * nc;
                    for c in c0..c1 {
                        let (p, q) = (g.coords[c], g.coords[c + 1]);
                        add(&mut self.marks.wire_space[row + c], owner);
                        if short && q + hw >= bl && p - hw <= bh {
                            add(&mut self.marks.wire_short[row + c], owner);
                        }
                    }
                }
            }
        }
        // The pad of the via above, whose site is on this layer.
        if let Some(p) = kit.pairs.get(l) {
            let g = &self.grids[l];
            mark_sites(
                g,
                info.horizontal,
                rect,
                p.bottom,
                kit.tech,
                lib,
                &mut self.marks,
                owner,
                None,
            );
        }
        // The pad of the via below, whose site is on the layer below.
        if l > 0 {
            let p = kit.pairs[l - 1];
            let g = &self.grids[l];
            mark_sites(
                g,
                info.horizontal,
                rect,
                p.top,
                kit.tech,
                lib,
                &mut self.marks,
                owner,
                Some(&self.grids[l - 1]),
            );
        }
    }

    /// Marks what a cut `rect` on the cut layer above routing layer `l` does to the via sites.
    pub fn mark_cut(&mut self, kit: &Kit<'_>, l: usize, rect: Rect, owner: u32) {
        let Some(p) = kit.pairs.get(l) else {
            return;
        };
        let lib = usize::from(p.cut_lib);
        let mut s = 0i64;
        for r in kit.tech.cut_spacing(lib, false) {
            s = s.max(i64::from(r.min));
        }
        let s = s as i32;
        let info = &kit.layers[l];
        let g = &self.grids[l];
        let (x0, x1) = (rect.lo.x - s - p.cut.hi.x, rect.hi.x + s - p.cut.lo.x);
        let (y0, y1) = (rect.lo.y - s - p.cut.hi.y, rect.hi.y + s - p.cut.lo.y);
        let (a0, a1, b0, b1, sa0, sa1, sb0, sb1) = if info.horizontal {
            (
                y0,
                y1,
                x0,
                x1,
                rect.lo.y - p.cut.hi.y,
                rect.hi.y - p.cut.lo.y,
                rect.lo.x - p.cut.hi.x,
                rect.hi.x - p.cut.lo.x,
            )
        } else {
            (
                x0,
                x1,
                y0,
                y1,
                rect.lo.x - p.cut.hi.x,
                rect.hi.x - p.cut.lo.x,
                rect.lo.y - p.cut.hi.y,
                rect.hi.y - p.cut.lo.y,
            )
        };
        let nc = g.coords.len();
        let i0 = g.lines.partition_point(|&t| t <= a0);
        let i1 = g.lines.partition_point(|&t| t < a1);
        let c0 = g.coords.partition_point(|&v| v <= b0);
        let c1 = g.coords.partition_point(|&v| v < b1);
        for i in i0..i1 {
            let row = g.base as usize + i * nc;
            for c in c0..c1 {
                add(&mut self.marks.via_space[row + c], owner);
                let (t, v) = (g.lines[i], g.coords[c]);
                if t >= sa0 && t <= sa1 && v >= sb0 && v <= sb1 {
                    add(&mut self.marks.via_short[row + c], owner);
                }
            }
        }
    }
}

/// Marks the via sites whose pad `pad` (about the site) comes too close to `rect` on the layer
/// of `g`. With `below`, a site is the node on that lower layer at the same point.
#[allow(
    clippy::too_many_arguments,
    reason = "one rule over a layer and its neighbour"
)]
fn mark_sites(
    g: &Grid,
    horizontal: bool,
    rect: Rect,
    pad: Rect,
    tech: &Tech,
    lib: usize,
    marks: &mut Marks,
    owner: u32,
    below: Option<&Grid>,
) {
    let pw = pad.width().min(pad.height());
    let rw = rect.width().min(rect.height());
    let s = tech.spacing(lib, pw, rw, 0, true) as i32;
    let (x0, x1) = (rect.lo.x - s - pad.hi.x, rect.hi.x + s - pad.lo.x);
    let (y0, y1) = (rect.lo.y - s - pad.hi.y, rect.hi.y + s - pad.lo.y);
    let (a0, a1, b0, b1) = if horizontal {
        (y0, y1, x0, x1)
    } else {
        (x0, x1, y0, y1)
    };
    let (sx0, sx1) = (rect.lo.x - pad.hi.x, rect.hi.x - pad.lo.x);
    let (sy0, sy1) = (rect.lo.y - pad.hi.y, rect.hi.y - pad.lo.y);
    let i0 = g.lines.partition_point(|&t| t <= a0);
    let i1 = g.lines.partition_point(|&t| t < a1);
    let c0 = g.coords.partition_point(|&v| v <= b0);
    let c1 = g.coords.partition_point(|&v| v < b1);
    let nc = g.coords.len();
    for i in i0..i1 {
        for c in c0..c1 {
            let (x, y) = if horizontal {
                (g.coords[c], g.lines[i])
            } else {
                (g.lines[i], g.coords[c])
            };
            let site = match below {
                None => Some(g.base as usize + i * nc + c),
                Some(d) => {
                    let (dl, dc) = (g.dn_line[c], g.dn_coord[i]);
                    (dl != NONE && dc != NONE).then(|| d.node(dl, dc) as usize)
                }
            };
            let Some(site) = site else { continue };
            add(&mut marks.via_space[site], owner);
            if x >= sx0 && x <= sx1 && y >= sy0 && y <= sy1 {
                add(&mut marks.via_short[site], owner);
            }
        }
    }
}
