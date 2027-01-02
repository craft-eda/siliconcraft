//! The graph of one window: the sparse grid of Dr. CU (G. Chen, C.-W. Pui, H. Li, E. F. Y. Young,
//! IEEE TCAD 2020, doi 10.1109/TCAD.2019.2927542, section III-C) built once per window and shared
//! by its nets, and the conflict marks of section III-A on its steps and via sites.
//!
//! **Nodes.** Per routing layer the kept tracks (*lines*) crossed with the *coordinates*: the
//! kept tracks of the two neighbouring layers and the two window edges along the layer. A track
//! is kept when some net of the window has a guide (with the margin) in its `GCell` row or column
//! on that layer, or a terminal needs it, so memory follows the tracks in use. A node is an index
//! into a dense range local to the window, `base + line * coords + coord`; nothing is sized by
//! the design. Every access point of a terminal adds its own lines (a line across the wires of
//! its layer and its coordinate as a line of the layer above), so a point is always a crossing and
//! there is no node outside the grids.
//!
//! **Marks.** Per step along a line and per via site, the owner of what is too close: nobody,
//! one net (its own wires and pins are no conflict to it), or several. Short and spacing have one
//! mark each. Marks are only added in the first pass, so the rule is a pure function of the set
//! of shapes and does not depend on their order.
//!
//! **Masks.** On a layer with masks each line has one ([`crate::masks`]), so the search state
//! does not change: what a mark asks of a line depends on the mask of the line and of the metal,
//! and a spacing table or a keep-out for one mask marks only the lines it holds for. The
//! queries are those of `sc-drc`. Metal given without a mask asks nothing of a mask clause.
//!
//! **Memory.** 16 bytes per node for the marks and 16 per line and coordinate for the tables,
//! plus the search record per node.

#![allow(
    clippy::many_single_char_names,
    clippy::similar_names,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_possible_wrap,
    reason = "the notation of the graph: layers, lines, coordinates, states; indexes below 2^31 inside one window"
)]

use std::cell::Cell;
use std::ops::Range;

use craft_core::geom::{Point, Rect};
use craft_core::mask::Mask;
use sc_drc::Tech;
use sc_drc::rules::{Axis, FacingEdge, Required, SpacingPair};

use crate::masks::WireMasks;

/// The most nodes of a window: node indexes of a search stay below 2^31, and the arrays
/// of a window stay small enough to allocate per thread.
const MAX_NODES: u64 = 1 << 30;
/// The lines either side of an access point between which its own wrong-way step lies.
const OWN_NEAR: usize = 4;
/// No line or coordinate.
pub(super) const NONE: u32 = u32::MAX;
/// No owner.
pub(super) const EMPTY: u32 = u32::MAX;
/// More than one net: priced once at the routed price, as a single conflict.
pub(super) const MANY: u32 = u32::MAX - 1;

/// An owner that is no net (an obstruction, a blockage, a pin that no net owns): it conflicts with
/// every net and is priced with the fixed factor. Merged with anything it stays `FIXED`.
pub(super) const FIXED: u32 = u32::MAX - 3;

/// A mark for the metal of a net that is no member of a repair clip: it costs the routed
/// price, like the metal of a member, but no violation names it and it is never routed again
/// there. Two nets that meet in a mark make it `MANY`.
pub(super) const HELD: u32 = u32::MAX - 2;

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
pub(crate) struct LayerInfo {
    /// The library index.
    pub lib: u16,
    /// True for horizontal wires.
    pub horizontal: bool,
    /// The wire width.
    pub width: i32,
    /// The tracks across the wires.
    pub tracks: Vec<i32>,
    /// The smallest track pitch of the layer itself (`getPitch` of the reference); 0 when the
    /// layer has fewer than two tracks.
    pub layer_pitch: i32,
    /// True when the layer has wrong-way steps: it is no `LEF58_RECTONLY` layer, it has
    /// no rules for wires against its direction, it has a neighbour layer and the factor is above 0.
    pub wrong_way: bool,
}

/// The whole-design tables a window reads.
#[derive(Clone, Debug)]
pub(crate) struct Kit<'a> {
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
    /// The masks of the wires and via pads.
    pub masks: &'a WireMasks,
    /// The reach of a via of the input from its origin: the access vias that a window chooses
    /// extend this far beyond its edge.
    pub extent: i32,
}

impl Kit<'_> {
    /// `base`, the price of a via of the smallest pitch, for the via whose upper layer is `upper`
    /// (`-1` is no layer: the base itself). The reference gives the via between two layers the
    /// length `VIACOST` times the pitch of the upper layer (`FlexGridGraph::initGrid`,
    /// `zHeights_`), so a via is dearer on the layers of a larger pitch.
    #[inline]
    pub fn via_scale(&self, base: u64, upper: usize) -> u64 {
        match self.layers.get(upper) {
            Some(l) if l.layer_pitch > 0 => base * l.layer_pitch as u64 / self.pitch.max(1) as u64,
            _ => base,
        }
    }

    /// The highest [`Self::via_scale`] of any via.
    pub fn via_max(&self, base: u64) -> u64 {
        (0..self.layers.len())
            .map(|u| self.via_scale(base, u))
            .max()
            .unwrap_or(base)
    }

    /// True when wires of layer `l` in the preferred direction must lie on its tracks
    /// (`LEF58_RIGHTWAYONGRIDONLY`): a line that is no track carries no such wire.
    #[inline]
    pub fn on_grid(&self, l: usize) -> bool {
        self.tech
            .layers
            .get(usize::from(self.layers[l].lib))
            .is_some_and(|t| t.right_way_on_grid.is_some())
    }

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
    /// The mask of each line; empty on a layer without masks.
    pub line_mask: Vec<Mask>,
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
    /// Per line: it is no track of the layer (a line made for an access point). A wire on it
    /// costs the wrong-way factor on top of its length, so a run goes along a track and an
    /// off-track line serves the last stretch to a pad.
    pub off_track: Vec<bool>,
    /// Per line: a wire may use it. A track is always usable. On a layer without wrong-way steps a
    /// line that is no track is usable when it is the own line of a terminal (the row a wire
    /// leaves the pad on); the lines of other points are no place to run or change layer, or a
    /// path would stair between the lines of neighbouring points. On a layer with wrong-way
    /// steps every line is usable.
    pub usable: Vec<bool>,
    /// Per coordinate the line of the layer above at it, or `NONE`.
    pub up_line: Vec<u32>,
    /// Per line the coordinate of the layer above at it, or `NONE`.
    pub up_coord: Vec<u32>,
    /// Per coordinate the line of the layer below at it, or `NONE`.
    pub dn_line: Vec<u32>,
    /// Per line the coordinate of the layer below at it, or `NONE`.
    pub dn_coord: Vec<u32>,
    /// The coordinates (indexes into `coords`) with wrong-way steps, sorted; empty on a layer
    /// without them. A step at coordinate `ww[k]` joins line `i` and line `i + 1`; its site is
    /// `i * ww.len() + k`.
    pub ww: Vec<u32>,
    /// Per coordinate the index into `ww`, or `NONE`; empty when `ww` is.
    pub ww_at: Vec<u32>,
    /// One bit per site: the step exists there.
    pub ww_on: Vec<u64>,
    /// Per index into `ww`: the step is at the coordinate of a terminal that is no track of the
    /// layer above, and only the nets of `ww_own` may take it.
    pub ww_priv: Vec<bool>,
    /// The (index into `ww`, net id) pairs that may take a private step, sorted.
    pub ww_own: Vec<(u32, u32)>,
    /// The first node.
    pub base: u32,
    /// Division by the number of coordinates, for decoding a node.
    pub div_nc: Div,
}

/// Division of a `u32` by a constant divisor without a division instruction: the quotient is the
/// high half of the product with the reciprocal rounded up to 64 bits (D. Lemire, O. Kaser,
/// N. Kurz, "Faster Remainder by Direct Computation", Software: Practice and Experience 2019,
/// doi 10.1002/spe.2689), exact for every dividend below 2^32.
#[derive(Clone, Copy, Debug)]
pub(super) struct Div {
    d: u32,
    m: u64,
}

impl Default for Div {
    /// The division by one, which a grid not built yet holds.
    fn default() -> Div {
        Div::new(1)
    }
}

impl Div {
    /// The division by `d`.
    ///
    /// # Panics
    /// When `d` is zero.
    pub fn new(d: u32) -> Div {
        assert!(d > 0, "division by zero");
        Div {
            d,
            m: (u64::MAX / u64::from(d)).wrapping_add(1),
        }
    }

    /// `n / d`.
    #[inline]
    pub fn quot(self, n: u32) -> u32 {
        if self.d <= 1 {
            n
        } else {
            ((u128::from(self.m) * u128::from(n)) >> 64) as u32
        }
    }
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

    /// True when the wrong-way step of `site` exists.
    #[inline]
    pub fn ww_has(&self, site: usize) -> bool {
        self.ww_on[site / 64] >> (site % 64) & 1 == 1
    }
}

/// The conflict marks of one window.
#[derive(Clone, Debug, Default)]
pub(super) struct Marks {
    pub wire_short: Vec<u32>,
    pub wire_space: Vec<u32>,
    pub via_short: Vec<u32>,
    pub via_space: Vec<u32>,
    /// Per layer the marks of its wrong-way sites; empty on a layer without them.
    pub ww: Vec<WwMarks>,
    /// Per pin node the marks of its access via.
    pub pin: Vec<super::pins::PinMark>,
    /// What a write does ([`Sink`]).
    pub sink: Sink,
    /// The writes logged by `sink`: slot and owner, in the order made.
    pub log: Vec<(u64, u32)>,
}

/// What [`Marks::put`] does with a write.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Sink {
    /// Merges the owner into the slot.
    #[default]
    Write,
    /// Merges the owner into the slot and logs the slot.
    Touch,
    /// Logs the slot and leaves the marks as they are.
    Record,
}

/// The arrays of the marks as the first part of a slot.
pub(super) const WIRE_SHORT: u32 = 0;
pub(super) const WIRE_SPACE: u32 = 1;
pub(super) const VIA_SHORT: u32 = 2;
pub(super) const VIA_SPACE: u32 = 3;
pub(super) const PIN_SHORT: u32 = 4;
pub(super) const PIN_SPACE: u32 = 5;
/// The first array of the wrong-way marks; two per layer ([`ww_kind`]).
const WW_FIRST: u32 = 8;
pub(super) const WW_SHORT: u32 = 0;
pub(super) const WW_SPACE: u32 = 1;

/// The array of the wrong-way marks `which` (`WW_*`) of layer `l`.
#[inline]
pub(super) fn ww_kind(l: usize, which: u32) -> u32 {
    WW_FIRST + 2 * l as u32 + which
}

/// A slot of the marks: one entry of one array, as the array and the index in it.
#[inline]
pub(super) fn slot(kind: u32, idx: usize) -> u64 {
    (u64::from(kind) << 32) | idx as u64
}

/// The marks of the wrong-way sites of one layer: the metal of the step (the width, from the
/// lower line to the upper) meets the shape (`short`) or is closer than the spacing (`space`). 8
/// bytes per site.
#[derive(Clone, Debug, Default)]
pub(super) struct WwMarks {
    pub short: Vec<u32>,
    pub space: Vec<u32>,
}

impl Marks {
    /// Merges `owner` into `slot`, as the sink says.
    #[inline]
    pub fn put(&mut self, slot: u64, owner: u32) {
        if self.sink != Sink::Write {
            self.log.push((slot, owner));
            if self.sink == Sink::Record {
                return;
            }
        }
        add(self.cell_mut(slot), owner);
    }

    /// The value of `slot`.
    pub fn get(&self, slot: u64) -> u32 {
        let (kind, i) = ((slot >> 32) as u32, (slot & 0xffff_ffff) as usize);
        match kind {
            WIRE_SHORT => self.wire_short[i],
            WIRE_SPACE => self.wire_space[i],
            VIA_SHORT => self.via_short[i],
            VIA_SPACE => self.via_space[i],
            PIN_SHORT => self.pin[i].short,
            PIN_SPACE => self.pin[i].space,
            k => {
                let m = &self.ww[((k - WW_FIRST) / 2) as usize];
                match (k - WW_FIRST) % 2 {
                    WW_SHORT => m.short[i],
                    _ => m.space[i],
                }
            }
        }
    }

    /// The entry of `slot`.
    fn cell_mut(&mut self, slot: u64) -> &mut u32 {
        let (kind, i) = ((slot >> 32) as u32, (slot & 0xffff_ffff) as usize);
        match kind {
            WIRE_SHORT => &mut self.wire_short[i],
            WIRE_SPACE => &mut self.wire_space[i],
            VIA_SHORT => &mut self.via_short[i],
            VIA_SPACE => &mut self.via_space[i],
            PIN_SHORT => &mut self.pin[i].short,
            PIN_SPACE => &mut self.pin[i].space,
            k => {
                let m = &mut self.ww[((k - WW_FIRST) / 2) as usize];
                match (k - WW_FIRST) % 2 {
                    WW_SHORT => &mut m.short[i],
                    _ => &mut m.space[i],
                }
            }
        }
    }

    /// True when every entry of every array equals the one of `o`, for the tests.
    #[cfg(test)]
    #[cfg(test)]
    pub(crate) fn same_cells(&self, o: &Marks) -> bool {
        let pins =
            |m: &Marks| -> Vec<(u32, u32)> { m.pin.iter().map(|p| (p.short, p.space)).collect() };
        let ww = |m: &Marks| -> Vec<(Vec<u32>, Vec<u32>)> {
            m.ww.iter()
                .map(|w| (w.short.clone(), w.space.clone()))
                .collect()
        };
        self.wire_short == o.wire_short
            && self.wire_space == o.wire_space
            && self.via_short == o.via_short
            && self.via_space == o.via_space
            && pins(self) == pins(o)
            && ww(self) == ww(o)
    }

    /// Sets `slot` to `v`.
    pub fn set(&mut self, slot: u64, v: u32) {
        *self.cell_mut(slot) = v;
    }

    /// The bytes the marks hold.
    pub fn bytes(&self) -> u64 {
        let v = [
            &self.wire_short,
            &self.wire_space,
            &self.via_short,
            &self.via_space,
        ]
        .iter()
        .map(|x| x.capacity() * 4)
        .sum::<usize>();
        let w = self
            .ww
            .iter()
            .map(|m| (m.short.capacity() + m.space.capacity()) * 4)
            .sum::<usize>();
        (v + w + self.pin.capacity() * 8) as u64
    }
}

/// A mark for what no net may cross: supply wiring of another net that meets other metal, or
/// an obstruction that meets metal of a net.
pub(super) const BLOCKED: u32 = u32::MAX - 4;

/// A mark for an obstruction or a routing blockage: blocked and fixed. A pin that meets it
/// unblocks it and leaves the fixed mark, for every net, the net of the pin included.
pub(super) const OBSTRUCT: u32 = u32::MAX - 5;

/// Flag on a net id: the mark is a pin of that net, a fixed shape for every other net.
pub(super) const PIN_FLAG: u32 = 1 << 30;
/// Flag on a net id: the mark is supply wiring of that net, blocked for every other net.
pub(super) const SUPPLY_FLAG: u32 = 1 << 29;
/// The net of a flagged mark.
const NET_MASK: u32 = SUPPLY_FLAG - 1;

/// True for a mark of a net, with or without flags (no special value).
#[inline]
pub(super) fn is_net_mark(m: u32) -> bool {
    m < OBSTRUCT
}

/// The net of a net mark: its flags removed.
#[inline]
pub(super) fn net_of(m: u32) -> u32 {
    m & NET_MASK
}

/// True when the mark `m` is metal of net `me`: the net's own wiring, pin or supply wiring.
#[inline]
pub(super) fn is_own(m: u32, me: u32) -> bool {
    m == me || (is_net_mark(m) && net_of(m) == me)
}

/// The mark of a pin of `net`.
#[inline]
pub(super) fn pin_mark(net: u32) -> u32 {
    net | PIN_FLAG
}

/// The mark of supply wiring of `net`.
#[inline]
pub(super) fn supply_mark(net: u32) -> u32 {
    net | SUPPLY_FLAG
}

/// True when `m` blocks every net but its own: supply wiring of a net, an obstruction or
/// `BLOCKED`.
#[inline]
pub(super) fn is_block(m: u32) -> bool {
    m == BLOCKED || m == OBSTRUCT || (is_net_mark(m) && m & SUPPLY_FLAG != 0)
}

/// True when `m` is a fixed shape that does not block, for every net but its own: `FIXED` or a
/// pin of a net.
#[inline]
pub(super) fn is_fixed(m: u32) -> bool {
    m == FIXED || (is_net_mark(m) && m & PIN_FLAG != 0 && m & SUPPLY_FLAG == 0)
}

#[inline]
pub(super) fn add(m: &mut u32, owner: u32) {
    let pin_or_fixed = |x: u32| is_fixed(x);
    *m = if *m == EMPTY || *m == owner {
        owner
    } else if is_net_mark(*m) && is_net_mark(owner) && net_of(*m) == net_of(owner) {
        *m | owner
    } else if (*m == OBSTRUCT && pin_or_fixed(owner)) || (owner == OBSTRUCT && pin_or_fixed(*m)) {
        // A pin or fixed shape only unblocks the obstruction: the fixed price stays, for the
        // net of the pin too.
        FIXED
    } else if is_block(*m) || is_block(owner) {
        BLOCKED
    } else if *m == FIXED || owner == FIXED {
        FIXED
    } else {
        MANY
    };
}

/// The mark of the owners `owners` added in order, for the tests.
#[cfg(test)]
pub(super) fn add_for_test(owners: &[u32]) -> u32 {
    let mut m = EMPTY;
    for &o in owners {
        add(&mut m, o);
    }
    m
}

/// The graph of one window, the same for all its nets.
#[derive(Clone, Debug, Default)]
pub(super) struct WindowGraph {
    /// Per layer.
    pub grids: Vec<Grid>,
    /// The nodes of all grids.
    pub n_nodes: u32,
    /// Columns and rows of the window.
    pub size: (usize, usize),
    /// One bit per grid node: a via there is priced like a short. A planar access point off the tracks
    /// has no valid via (its pad would break a rule with the pin), so a path ends the
    /// run there with a via of its own only when nothing else connects.
    pub no_via: Vec<u64>,
    /// The conflict marks.
    pub marks: Marks,
    /// The access points made so far with the id of their net: layer, point, net.
    pub owned: Vec<(u8, Point, u32)>,
    /// More search states than a window may have: nothing else of the graph is usable.
    pub too_large: bool,
    /// The pin nodes: the access vias of the terminals.
    pub pins: super::pins::PinTable,
}

/// What the build asks of a layer.
#[derive(Clone, Debug, Default)]
pub(super) struct LayerUse {
    /// Tracks that must stay.
    pub forced: Vec<i32>,
    /// Coordinates along the wires that must be coordinates of the layer, without a line of the
    /// layer next to it there: a node is made for the crossing with each line of the layer,
    /// none for the coordinate itself.
    pub coords: Vec<i32>,
}

impl Grid {
    /// The mask of line `i`.
    #[inline]
    pub fn mask_of(&self, i: usize) -> Mask {
        self.line_mask.get(i).copied().flatten()
    }

    /// The masks the lines have, once each; one unknown mask on a layer without masks.
    fn mask_values(&self) -> Vec<Mask> {
        let mut v = self.line_mask.clone();
        v.sort_unstable();
        v.dedup();
        if v.is_empty() {
            v.push(None);
        }
        v
    }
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
            let start = nearest(&info.tracks, lo) as usize;
            let end = nearest(&info.tracks, hi) as usize;
            let u = &uses[l];
            let mut lines: Vec<i32> = info.tracks[start..end].to_vec();
            lines.extend(u.forced.iter().copied());
            lines.sort_unstable();
            lines.dedup();
            let off_track: Vec<bool> = lines
                .iter()
                .map(|t| info.tracks.binary_search(t).is_err())
                .collect();
            // On a layer with wrong-way steps a path changes line by a priced jog, so every line
            // may be used; on a layer without them the lines made for points would only serve
            // as stairs of short jogs between neighbouring points.
            // A layer that asks for wires on its tracks has no jog onto a line that is no track:
            // the wire there could not go on.
            let usable: Vec<bool> = off_track
                .iter()
                .map(|&o| !o || (info.wrong_way && !kit.on_grid(l)))
                .collect();
            let line_mask = if kit.masks.reads(info.lib) {
                lines.iter().map(|&t| kit.masks.line(info.lib, t)).collect()
            } else {
                Vec::new()
            };
            grids.push(Grid {
                lines,
                line_mask,
                off_track,
                usable,
                ..Grid::default()
            });
        }
        let mut base = 0u64;
        for l in 0..n {
            let info = &kit.layers[l];
            let (lo, hi) = if info.horizontal {
                (rect.lo.x, rect.hi.x)
            } else {
                (rect.lo.y, rect.hi.y)
            };
            let mut coords = vec![lo, hi];
            coords.extend(uses[l].coords.iter().copied());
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
            g.div_nc = Div::new(g.coords.len().max(1) as u32);
            base += g.nodes() as u64;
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
        if base > MAX_NODES {
            return WindowGraph {
                too_large: true,
                ..WindowGraph::default()
            };
        }
        let nodes = base as usize;
        WindowGraph {
            grids,
            no_via: vec![0; nodes / 64 + 1],
            n_nodes: base as u32,
            owned: Vec::new(),
            size,
            too_large: false,
            pins: super::pins::PinTable::default(),
            marks: Marks {
                wire_short: vec![EMPTY; nodes],
                wire_space: vec![EMPTY; nodes],
                via_short: vec![EMPTY; nodes],
                via_space: vec![EMPTY; nodes],
                ww: Vec::new(),
                pin: Vec::new(),
                sink: Sink::Write,
                log: Vec::new(),
            },
        }
    }

    /// The nodes on the lines that are tracks of their layer, and on the lines made for access
    /// points.
    pub fn node_split(&self) -> (u64, u64) {
        let (mut track, mut line) = (0u64, 0u64);
        for g in &self.grids {
            let off = g.off_track.iter().filter(|&&o| o).count() as u64;
            let nc = g.coords.len() as u64;
            line += off * nc;
            track += (g.lines.len() as u64 - off) * nc;
        }
        (track, line)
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
        let i = g.div_nc.quot(d);
        (i, d - i * nc)
    }

    /// The layer and point of any node.
    pub fn point_of(&self, kit: &Kit<'_>, node: u32) -> (u8, Point) {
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

    /// The grid node at `at` on layer `l`, when `at` is a crossing of a line and a coordinate.
    pub fn grid_node(&self, kit: &Kit<'_>, l: usize, at: Point) -> Option<u32> {
        let (a, b) = if kit.layers[l].horizontal {
            (at.y, at.x)
        } else {
            (at.x, at.y)
        };
        let g = self.grids.get(l)?;
        let i = g.lines.binary_search(&a).ok()?;
        let c = g.coords.binary_search(&b).ok()?;
        Some(g.node(i as u32, c as u32))
    }

    /// The node of a point of a terminal: a crossing of its own lines (see
    /// [`super::window::force_point`]); `None` when the layer has no line there.
    pub fn terminal(&mut self, kit: &Kit<'_>, l: usize, at: Point, id: u32) -> Option<u32> {
        // The line of a terminal is its own, whatever made the terminal (a pin, a point an
        // earlier window chose at a crossing, the end of kept metal): a connection is never
        // lost to the rule on lines.
        self.own_point(kit, l, at, id);
        self.grid_node(kit, l, at)
    }

    /// Prices every via at the point `at` of layer `l`: the one up to the layer above (the site is
    /// the node on `l`) and the one down to the layer below (the site is the node on `l - 1`).
    pub fn forbid_vias_at(&mut self, kit: &Kit<'_>, l: usize, at: Point) {
        for o in [Some(l), l.checked_sub(1)].into_iter().flatten() {
            if o < self.grids.len()
                && let Some(n) = self.grid_node(kit, o, at)
            {
                self.forbid_via(n);
            }
        }
    }

    /// Forbids a via at grid node `n`.
    pub fn forbid_via(&mut self, n: u32) {
        self.no_via[n as usize / 64] |= 1 << (n % 64);
    }

    /// True when a via may be placed at grid node `n`.
    #[inline]
    pub fn via_ok(&self, n: usize) -> bool {
        self.no_via[n / 64] >> (n % 64) & 1 == 0
    }

    /// Records an access point at `at` on layer `l` of the net `id`: its own line is usable
    /// ([`Grid::usable`]) and the net may turn at its coordinate ([`Grid::ww_priv`]).
    pub fn own_point(&mut self, kit: &Kit<'_>, l: usize, at: Point, id: u32) {
        self.owned.push((l as u8, at, id));
        let a = if kit.layers[l].horizontal { at.y } else { at.x };
        if let Some(g) = self.grids.get_mut(l)
            && let Ok(i) = g.lines.binary_search(&a)
        {
            g.usable[i] = true;
        }
    }

    /// Lays out the wrong-way steps and their marks, once all terminals are in.
    pub fn finish(&mut self, kit: &Kit<'_>) {
        self.build_ww(kit);
    }

    /// The wrong-way steps of every layer that has them: they lie on the tracks of the layer
    /// above, as in `TritonRoute`, section V-A. Per layer: every coordinate of the tracks of the
    /// neighbouring layer (the layer above, at the top the one below) between every pair of
    /// lines, and the coordinate of an access point that is no such track between the lines
    /// within `OWN_NEAR` of it.
    #[allow(
        clippy::too_many_lines,
        reason = "the layers, the ranks and the ranges in order"
    )]
    fn build_ww(&mut self, kit: &Kit<'_>) {
        let n = self.grids.len();
        self.marks.ww = vec![WwMarks::default(); n];
        for l in 0..n {
            if !kit.layers[l].wrong_way {
                continue;
            }
            let g = &self.grids[l];
            let nl = g.lines.len();
            if nl < 2 {
                continue;
            }
            let on_track = if g.up_line.is_empty() {
                &g.dn_line
            } else {
                &g.up_line
            };
            // Only the tracks of the layer above carry steps: a line made for an access point
            // is no place to turn, or two lines a few DBU apart would be joined by a jog.
            let above = &kit.layers[if g.up_line.is_empty() { l - 1 } else { l + 1 }].tracks;
            let horizontal = kit.layers[l].horizontal;
            let elig: Vec<u32> = (0..g.coords.len() as u32)
                .filter(|&c| {
                    on_track[c as usize] != NONE
                        && above.binary_search(&g.coords[c as usize]).is_ok()
                })
                .collect();
            let near = OWN_NEAR;
            // The coordinate of an access point that is no track of the layer above is a step
            // of its own, between the lines within `near` of the point and for the nets that
            // have a point there only: the wire leaves the pad straight (the published grid has
            // a line through every access point) and no other net may turn there. It is no
            // rank of `elig`, so `near` and `every` count real tracks only.
            let mut own: Vec<(u32, u32, usize, usize)> = Vec::new();
            for &(tl, at, id) in &self.owned {
                if usize::from(tl) != l {
                    continue;
                }
                let (a, b) = if horizontal {
                    (at.y, at.x)
                } else {
                    (at.x, at.y)
                };
                let li = g.lines.partition_point(|&t| t < a);
                let (p0, p1) = (li.saturating_sub(near), (li + near).min(nl - 1));
                if let Ok(c) = g.coords.binary_search(&b)
                    && on_track[c] != NONE
                    && above.binary_search(&b).is_err()
                    && p0 < p1
                {
                    own.push((c as u32, id, p0, p1));
                }
            }
            own.sort_unstable();
            own.dedup();
            let mut ww: Vec<u32> = elig
                .iter()
                .copied()
                .chain(own.iter().map(|o| o.0))
                .collect();
            ww.sort_unstable();
            ww.dedup();
            if ww.is_empty() {
                continue;
            }
            let k_at = |c: u32| ww.binary_search(&c).unwrap_or(0);
            let nww = ww.len();
            let sites = (nl - 1) * nww;
            let mut on = vec![0u64; sites / 64 + 1];
            let mut set = |i: usize, k: usize| {
                let s = i * nww + k;
                on[s / 64] |= 1 << (s % 64);
            };
            for &c in &elig {
                for i in 0..nl - 1 {
                    set(i, k_at(c));
                }
            }
            for &(c, _, p0, p1) in &own {
                for i in p0..p1 {
                    set(i, k_at(c));
                }
            }
            let mut at = vec![NONE; g.coords.len()];
            for (k, &c) in ww.iter().enumerate() {
                at[c as usize] = k as u32;
            }
            let mut ww_priv = vec![false; nww];
            let mut ww_own: Vec<(u32, u32)> = Vec::with_capacity(own.len());
            for &(c, id, ..) in &own {
                let k = k_at(c);
                ww_priv[k] = true;
                ww_own.push((k as u32, id));
            }
            ww_own.sort_unstable();
            let g = &mut self.grids[l];
            g.ww = ww;
            g.ww_at = at;
            g.ww_on = on;
            g.ww_priv = ww_priv;
            g.ww_own = ww_own;
            self.marks.ww[l] = WwMarks {
                short: vec![EMPTY; sites],
                space: vec![EMPTY; sites],
            };
        }
    }

    /// [`WindowGraph::mark_metal_of`] for metal of no known mask.
    pub fn mark_metal(&mut self, kit: &Kit<'_>, l: usize, rect: Rect, owner: u32) {
        self.mark_metal_of(kit, l, rect, None, owner);
    }

    /// Marks what metal `rect` of the mask `mask` on layer `l` of `owner` does to wires and
    /// vias around it.
    #[allow(clippy::too_many_lines, reason = "wire steps, then the two via pads")]
    pub fn mark_metal_of(&mut self, kit: &Kit<'_>, l: usize, rect: Rect, mask: Mask, owner: u32) {
        let info = &kit.layers[l];
        self.mark_pins_of(kit, info.lib, rect, mask, owner, false);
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
        let side = kit.tech.classic_spacing(lib, w, rmin, r_along, true) as i32;
        let end = kit.tech.classic_spacing(lib, w, rmin, 0, true) as i32;
        // What a wire is asked depends on the mask of its line, so the lines of each mask are
        // marked in turn.
        for line_mask in self.grids[l].mask_values() {
            // A wire of the grid beside `rect` and in front of it; neither has a known length.
            // The end of the wire is a line end, its side is not known to be one; each side of
            // `rect` is read as a whole edge.
            let wire = Beside {
                edge: [
                    [FacingEdge::Unknown, line_end(r_along)],
                    [line_end(w), line_end(r_across)],
                ],
                width: [w, rmin],
                across: [Some(w), Some(r_across)],
                along: [None, None],
                run: [Some(r_along), Some(w.min(r_across))],
                mask: [line_mask, mask],
            };
            let keep = Keep {
                classic: [side, end],
                tables: table_gaps(kit.tech, lib, info.horizontal, &wire),
            };
            let [side, end] = keep.most();
            // The room at the line ends: of `rect`, and of a wire that ends beside it.
            let room = LineEndRoom::of(kit.tech, lib, (r_across, mask), (w, line_mask));
            let (near, far) = room.map_or((side, end), |r| (side.max(r.beside), end.max(r.along)));
            // Wire steps.
            {
                let g = &self.grids[l];
                let (nl, nc) = (g.lines.len(), g.coords.len());
                if nc >= 2 && nl > 0 {
                    let i0 = g.lines.partition_point(|&t| t + hw + near <= al);
                    let i1 = g.lines.partition_point(|&t| t - hw - near < ah);
                    let c0 = g
                        .coords
                        .partition_point(|&v| v + hw + far <= bl)
                        .saturating_sub(1);
                    let c1 = g.coords.partition_point(|&v| v - hw - far < bh).min(nc - 1);
                    let base = g.base as usize;
                    for i in i0..i1 {
                        if self.grids[l].mask_of(i) != line_mask {
                            continue;
                        }
                        let t = self.grids[l].lines[i];
                        let short = t + hw >= al && t - hw <= ah;
                        let row = base + i * nc;
                        let gap_across = (al - (t + hw)).max(t - hw - ah);
                        for c in c0..c1 {
                            let g = &self.grids[l];
                            let (p, q) = (g.coords[c], g.coords[c + 1]);
                            let gap_along = (bl - (q + hw)).max(p - hw - bh);
                            let spacing = gap_across < side
                                && gap_along < end
                                && keep.holds(gap_across, gap_along);
                            if !spacing && !room.is_some_and(|r| r.holds(gap_across, gap_along)) {
                                continue;
                            }
                            self.marks.put(slot(WIRE_SPACE, row + c), owner);
                            if short && q + hw >= bl && p - hw <= bh {
                                self.marks.put(slot(WIRE_SHORT, row + c), owner);
                            }
                        }
                    }
                }
            }
            // A via pad as long as the line end enclosures make it (`Tech::line_end_metal`);
            // the pad itself without such a rule.
            let ended = |cut_lib: u16, cut: Rect, pad: Rect| {
                kit.tech.line_end_metal_of(
                    (lib, line_mask),
                    usize::from(cut_lib),
                    cut,
                    pad,
                    Axis::along(info.horizontal),
                    &|_| false,
                )
            };
            // The pad of the via above, whose site is on this layer.
            if let Some(p) = kit.pairs.get(l) {
                let g = &self.grids[l];
                mark_sites(
                    g,
                    info.horizontal,
                    (rect, mask),
                    (ended(p.cut_lib, p.cut, p.bottom), line_mask),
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
                    (rect, mask),
                    (ended(p.cut_lib, p.cut, p.top), line_mask),
                    kit.tech,
                    lib,
                    &mut self.marks,
                    owner,
                    Some(&self.grids[l - 1]),
                );
            }
        }
        self.mark_ww(kit, l, rect, mask, owner);
    }

    /// The metal of the wrong-way step at (`i`, `c`) of layer `l` as (low, high) across the
    /// lines and (low, high) along them: the width about the coordinate, from the lower line to
    /// the upper.
    #[inline]
    fn ww_box(&self, kit: &Kit<'_>, l: usize, i: usize, c: usize) -> (i32, i32, i32, i32) {
        let g = &self.grids[l];
        let hw = kit.layers[l].width / 2;
        let b = g.coords[c];
        (g.lines[i] - hw, g.lines[i + 1] + hw, b - hw, b + hw)
    }

    /// Calls `f` with the site of every wrong-way step of layer `l` whose metal, grown by `reach`
    /// across and along the lines, meets the box (`al`, `ah`, `bl`, `bh`) (across the lines,
    /// along them); closed, so touching meets.
    pub fn ww_sites_near(
        &self,
        kit: &Kit<'_>,
        l: usize,
        (al, ah, bl, bh): (i32, i32, i32, i32),
        reach: i32,
        mut f: impl FnMut(usize, usize, usize),
    ) {
        let g = &self.grids[l];
        let (nl, nww) = (g.lines.len(), g.ww.len());
        if nww == 0 || nl < 2 {
            return;
        }
        let hw = kit.layers[l].width / 2;
        let i0 = g
            .lines
            .partition_point(|&t| t + hw + reach < al)
            .saturating_sub(1);
        let i1 = g
            .lines
            .partition_point(|&t| t - hw - reach <= ah)
            .min(nl - 1);
        let k0 =
            g.ww.partition_point(|&c| g.coords[c as usize] + hw + reach < bl);
        let k1 =
            g.ww.partition_point(|&c| g.coords[c as usize] - hw - reach <= bh);
        for i in i0..i1 {
            for k in k0..k1 {
                let site = i * nww + k;
                if g.ww_has(site) {
                    f(i, k, site);
                }
            }
        }
    }

    /// Marks the wrong-way steps of layer `l` that the metal `rect` of `owner` meets or comes
    /// too close to. The step is the metal of the wire width from its lower line to its upper;
    /// beside it the spacing is read at the longest run it can have (its own length), beyond its
    /// ends at no run, the pessimism of `TritonRoute` (IEEE TCAD 2021, section V-A).
    fn mark_ww(&mut self, kit: &Kit<'_>, l: usize, rect: Rect, mask: Mask, owner: u32) {
        if self.marks.ww.get(l).is_none_or(|m| m.short.is_empty()) {
            return;
        }
        let info = &kit.layers[l];
        let lib = usize::from(info.lib);
        let horizontal = info.horizontal;
        let (al, ah, bl, bh) = if horizontal {
            (rect.lo.y, rect.hi.y, rect.lo.x, rect.hi.x)
        } else {
            (rect.lo.x, rect.hi.x, rect.lo.y, rect.hi.y)
        };
        let rmin = rect.width().min(rect.height());
        let w = i64::from(info.width);
        let reach = kit.tech.reach(lib);
        let mut sites: Vec<(usize, usize, usize)> = Vec::new();
        self.ww_sites_near(kit, l, (al, ah, bl, bh), reach, |i, k, s| {
            sites.push((i, k, s));
        });
        let end = kit.tech.classic_spacing(lib, w, rmin, 0, true) as i32;
        let r_across = i64::from(ah - al);
        for (i, k, site) in sites {
            let c = self.grids[l].ww[k] as usize;
            let (a0, a1, b0, b1) = self.ww_box(kit, l, i, c);
            let run = i64::from(a1 - a0);
            let side = kit.tech.classic_spacing(lib, w, rmin, run, true) as i32;
            // The step can go on over more lines: its length across them is not known.
            let step = Beside {
                edge: [
                    [line_end(w), line_end(i64::from(bh - bl))],
                    [FacingEdge::Unknown, line_end(r_across)],
                ],
                width: [w, rmin],
                across: [None, Some(r_across)],
                along: [Some(w), None],
                run: [Some(w), Some(r_across)],
                // A step takes the mask of its lower line, as the wire it becomes does.
                mask: [self.grids[l].mask_of(i), mask],
            };
            let keep = Keep {
                classic: [end, side],
                tables: table_gaps(kit.tech, lib, horizontal, &step),
            };
            let [across, along] = keep.most();
            let (gap_a, gap_b) = ((al - a1).max(a0 - ah), (bl - b1).max(b0 - bh));
            if gap_a < across && gap_b < along && keep.holds(gap_a, gap_b) {
                self.marks.put(slot(ww_kind(l, WW_SPACE), site), owner);
                if gap_a <= 0 && gap_b <= 0 {
                    self.marks.put(slot(ww_kind(l, WW_SHORT), site), owner);
                }
            }
        }
    }

    /// Marks what a cut `rect` on the cut layer above routing layer `l` does to the via sites.
    pub fn mark_cut(&mut self, kit: &Kit<'_>, l: usize, rect: Rect, owner: u32) {
        let Some(p) = kit.pairs.get(l) else {
            return;
        };
        self.mark_pins(kit, p.cut_lib, rect, owner, true);
        let lib = usize::from(p.cut_lib);
        // The largest spacing between two cuts of different owners: the classic rules and the
        // entries of the tables.
        let s = kit.tech.cut_reach(lib);
        let (lines, coords, short) = self.cut_sites(kit, l, rect, s);
        let nc = self.grids[l].coords.len();
        let base = self.grids[l].base as usize;
        for i in lines {
            let row = base + i * nc;
            for c in coords.clone() {
                self.marks.put(slot(VIA_SPACE, row + c), owner);
                let g = &self.grids[l];
                let (t, v) = (g.lines[i], g.coords[c]);
                if t >= short[0] && t <= short[1] && v >= short[2] && v <= short[3] {
                    self.marks.put(slot(VIA_SHORT, row + c), owner);
                }
            }
        }
        self.mark_cut_across(kit, p.cut_lib, rect, owner);
    }

    /// Marks the via sites of the cut layers that have a `LAYER` spacing table with cut layer
    /// `cut_lib` and are too close to its cut `rect` of another net, by the query of the
    /// checker. Nothing without such a table. The cuts of the net itself are priced by the
    /// search, not by a mark.
    pub fn mark_cut_across(&mut self, kit: &Kit<'_>, cut_lib: u16, rect: Rect, owner: u32) {
        for (k, q) in kit.pairs.iter().enumerate() {
            let (lib, other) = (usize::from(q.cut_lib), usize::from(cut_lib));
            let Some(s) = kit.tech.cut_layers_reach(lib, other) else {
                continue;
            };
            let (lines, coords, _) = self.cut_sites(kit, k, rect, s);
            let horizontal = kit.layers[k].horizontal;
            let nc = self.grids[k].coords.len();
            for i in lines {
                for c in coords.clone() {
                    let g = &self.grids[k];
                    let at = crossing(horizontal, g.lines[i], g.coords[c]);
                    let cut = super::window::moved(q.cut, at);
                    // The metal about either cut in the end is not known: a wire can lie over
                    // the pad and past it. So a clause of a table that asks for metal is taken
                    // as met, and the mark is never looser than the check.
                    if kit.tech.cut_layers_hit(
                        (lib, cut),
                        (other, rect),
                        false,
                        false,
                        || false,
                        |_| [i64::MAX; 4],
                    ) {
                        let row = g.base as usize + i * nc;
                        self.marks.put(slot(VIA_SPACE, row + c), owner);
                    }
                }
            }
        }
    }

    /// Marks the via sites of the pair of cut layer `cut_lib` whose cut is closer to the cut
    /// `rect` of another net than the rules `rules` of the layer allow: `rect` has its adjacent
    /// cuts among the shapes of the clip already (`Engine::adjacent_qualified`), so a cut of any
    /// net within the spacing breaks the rule, by the query of the checker. A `SAMENET` rule
    /// and a rule whose class `rect` is not ask nothing of a via here. Sites that would only
    /// give `rect` one more adjacent cut are left to the check of the repair.
    pub fn mark_adjacent(
        &mut self,
        kit: &Kit<'_>,
        cut_lib: u16,
        rect: Rect,
        rules: &[usize],
        owner: u32,
    ) {
        let lib = usize::from(cut_lib);
        let all = kit.tech.adjacent_rules(lib);
        for (k, q) in kit.pairs.iter().enumerate() {
            if q.cut_lib != cut_lib {
                continue;
            }
            for r in rules.iter().filter_map(|&r| all.get(r)) {
                let (lines, coords, _) = self.cut_sites(kit, k, rect, r.rule.spacing);
                let horizontal = kit.layers[k].horizontal;
                let nc = self.grids[k].coords.len();
                for i in lines {
                    for c in coords.clone() {
                        let g = &self.grids[k];
                        let at = crossing(horizontal, g.lines[i], g.coords[c]);
                        let cut = super::window::moved(q.cut, at);
                        if kit.tech.adjacent_keeps_off(lib, r, rect, cut) {
                            let row = g.base as usize + i * nc;
                            self.marks.put(slot(VIA_SPACE, row + c), owner);
                        }
                    }
                }
            }
        }
    }

    /// The via sites of the pair `l` whose cut comes closer than `s` to `rect` in x and in y:
    /// the range of lines and of coordinates, and the bounds (line low and high, coordinate low
    /// and high) of the sites whose cut meets `rect`.
    fn cut_sites(
        &self,
        kit: &Kit<'_>,
        l: usize,
        rect: Rect,
        s: i32,
    ) -> (Range<usize>, Range<usize>, [i32; 4]) {
        let p = &kit.pairs[l];
        let info = &kit.layers[l];
        let g = &self.grids[l];
        let (x0, x1) = (rect.lo.x - s - p.cut.hi.x, rect.hi.x + s - p.cut.lo.x);
        let (y0, y1) = (rect.lo.y - s - p.cut.hi.y, rect.hi.y + s - p.cut.lo.y);
        let (a0, a1, b0, b1, short) = if info.horizontal {
            (
                y0,
                y1,
                x0,
                x1,
                [
                    rect.lo.y - p.cut.hi.y,
                    rect.hi.y - p.cut.lo.y,
                    rect.lo.x - p.cut.hi.x,
                    rect.hi.x - p.cut.lo.x,
                ],
            )
        } else {
            (
                x0,
                x1,
                y0,
                y1,
                [
                    rect.lo.x - p.cut.hi.x,
                    rect.hi.x - p.cut.lo.x,
                    rect.lo.y - p.cut.hi.y,
                    rect.hi.y - p.cut.lo.y,
                ],
            )
        };
        let i0 = g.lines.partition_point(|&t| t <= a0);
        let i1 = g.lines.partition_point(|&t| t < a1);
        let c0 = g.coords.partition_point(|&v| v <= b0);
        let c1 = g.coords.partition_point(|&v| v < b1);
        (i0..i1, c0..c1, short)
    }
}

/// The point where the line at `line` across the wires of a layer crosses the coordinate
/// `coord` along them.
pub(super) fn crossing(horizontal: bool, line: i32, coord: i32) -> Point {
    if horizontal {
        Point { x: coord, y: line }
    } else {
        Point { x: line, y: coord }
    }
}

/// Two shapes of one routing layer as the router knows them before it places them: each by its
/// width and its extents across and along the wires of the layer, `None` when not known.
pub(crate) struct Beside {
    pub width: [i64; 2],
    pub across: [Option<i64>; 2],
    pub along: [Option<i64>; 2],
    /// The longest run length the pair can have: at a gap across the wires, and at a gap
    /// along them.
    pub run: [Option<i64>; 2],
    /// The edge of each shape that faces the other: across a gap across the wires, and across
    /// a gap along them.
    pub edge: [[FacingEdge; 2]; 2],
    /// The mask of each shape.
    pub mask: [Mask; 2],
}

/// A whole edge of a shape, `length` long, between two convex corners.
pub(crate) fn line_end(length: i64) -> FacingEdge {
    FacingEdge::LineEnd(length)
}

/// What the `LEF58_SPACINGTABLE` tables of a layer ask the router to keep free between two
/// shapes: a region of the gap across the wires and the gap along them. A gap below 1 is an
/// overlap or a touch along that axis.
#[derive(Clone, Debug)]
pub(crate) struct TableGaps<'t> {
    tech: &'t Tech,
    lib: usize,
    /// The pair asked about for a gap across the wires, without the gap.
    side: SpacingPair,
    /// The same for a gap along them.
    end: SpacingPair,
    /// The last answer of [`TableGaps::beside`], by its gap: a long shape asks the same for
    /// every step beside it.
    last: Cell<(i32, bool)>,
    /// The largest gap across the wires that shapes not apart along them may need.
    across: i32,
    /// The same along the wires.
    along: i32,
    /// The distance between shapes apart along both axes.
    corner: i64,
    /// The windows of a negative run length for shapes apart along both axes: two rectangles
    /// `[across, along]` of gaps, both strict. Outside them no table holds such a gap on its
    /// own; inside, [`TableGaps::diagonal`] asks at the gap.
    windows: [[i32; 2]; 2],
}

impl TableGaps<'_> {
    /// Whether shapes that are not apart along the wires are too close at the gap `across`
    /// them, above 0. The query is asked about this gap, so a gap that the tables allow
    /// exactly is legal although a larger one is not.
    pub fn beside(&self, across: i32) -> bool {
        if across >= self.across {
            return false;
        }
        let (gap, held) = self.last.get();
        if gap == across {
            return held;
        }
        let held = self.at_gap(&self.side, across);
        self.last.set((across, held));
        held
    }

    /// Whether shapes that are not apart across the wires are too close at the gap `along`
    /// them, above 0.
    pub fn ahead(&self, along: i32) -> bool {
        along < self.along && self.at_gap(&self.end, along)
    }

    fn at_gap(&self, q: &SpacingPair, gap: i32) -> bool {
        let q = SpacingPair {
            gap: Some(i64::from(gap)),
            ..*q
        };
        let need = self.tech.table_spacing(self.lib, &q);
        need.is_some_and(|r| i64::from(gap) < r.largest())
    }

    /// Whether the gaps `across` and `along` are too small.
    pub fn holds(&self, across: i32, along: i32) -> bool {
        match (across > 0, along > 0) {
            (false, false) => self.across > 0 || self.along > 0,
            (true, false) => self.beside(across),
            (false, true) => self.ahead(along),
            (true, true) => self.diagonal(across, along),
        }
    }

    /// Whether shapes apart along both axes are too close at the gaps `across` and `along`,
    /// both above 0. Each axis is asked at its own gap, with the other gap as the negative run
    /// length, as the checker reads such a pair.
    fn diagonal(&self, across: i32, along: i32) -> bool {
        let [most_across, most_along] = self.most();
        if across >= most_across || along >= most_along {
            return false;
        }
        let (a, b) = (i64::from(across), i64::from(along));
        let held = |q: &SpacingPair, gap: i64, run: i64| {
            self.apart(q, run, Some(gap))
                .is_some_and(|r| gap < r.maxxy || a * a + b * b < r.euclid * r.euclid)
        };
        held(&self.side, a, -b) || held(&self.end, b, -a)
    }

    /// What the tables ask of the pair `q` at the run length `run`, below 0.
    fn apart(&self, q: &SpacingPair, run: i64, gap: Option<i64>) -> Option<Required> {
        let q = SpacingPair {
            gap,
            run: Some(run),
            ..*q
        };
        self.tech.table_spacing(self.lib, &q)
    }

    /// The least gap along the wires from which on every gap is legal for shapes apart along
    /// both axes by `across` across them; 0 when every gap is. Where the legal gaps have a hole
    /// below it, the hole counts as closed, and the distance between the shapes is held without
    /// the allowances: one interval a track.
    pub fn corner_along(&self, across: i32) -> i32 {
        let gap = i64::from(across);
        let left = self.corner * self.corner - gap * gap;
        let mut least = if left > 0 {
            i32::try_from((left - 1).isqrt() + 1).unwrap_or(i32::MAX)
        } else {
            0
        };
        let [side, end] = self.windows;
        if across < side[0] {
            // The answer for the gap across changes at the thresholds of the run length only, so
            // the largest gap along of each step stands for the step.
            for reach in self.tech.table_runs(self.lib).iter().map(|r| -r) {
                if reach <= least.max(1) {
                    break;
                }
                let need = self.apart(&self.side, 1 - i64::from(reach), Some(gap));
                if need.is_some_and(|r| gap < r.maxxy) {
                    least = reach;
                    break;
                }
            }
        }
        if across < end[0] {
            // The run length is fixed. Below what is asked without a gap, only the gaps of an
            // allowance are legal.
            let need = self.apart(&self.end, -gap, None).map_or(0, |r| r.maxxy);
            let mut top = i32::try_from(need).unwrap_or(i32::MAX) - 1;
            while top >= least.max(1) {
                let b = i64::from(top);
                if self
                    .apart(&self.end, -gap, Some(b))
                    .is_some_and(|r| b < r.maxxy)
                {
                    least = top + 1;
                    break;
                }
                top -= 1;
            }
        }
        least
    }

    /// The gaps across and along the wires from which every pair of shapes is legal.
    pub fn most(&self) -> [i32; 2] {
        let corner = i32::try_from(self.corner).unwrap_or(i32::MAX);
        [
            self.across
                .max(corner)
                .max(self.windows[0][0])
                .max(self.windows[1][0]),
            self.along
                .max(corner)
                .max(self.windows[0][1])
                .max(self.windows[1][1]),
        ]
    }

    /// The gap along the wires that shapes not apart across them keep.
    pub fn along(&self) -> i32 {
        self.along
    }

    /// The gap across the wires that shapes not apart along them keep.
    #[cfg(test)]
    pub fn across(&self) -> i32 {
        self.across
    }
}

/// The spacing of a mark: the rectangle of gaps `[across, along]` of the classic rules, and the
/// region of the tables of the layer.
#[derive(Clone, Debug)]
pub(crate) struct Keep<'t> {
    pub classic: [i32; 2],
    pub tables: Option<TableGaps<'t>>,
}

impl Keep<'_> {
    /// The gaps across and along the wires from which nothing is marked.
    pub fn most(&self) -> [i32; 2] {
        let t = self.tables.as_ref().map_or([0, 0], TableGaps::most);
        [self.classic[0].max(t[0]), self.classic[1].max(t[1])]
    }

    /// Whether gaps inside [`Keep::most`] are too small. Without tables all of them are.
    #[inline]
    pub fn holds(&self, across: i32, along: i32) -> bool {
        self.tables.as_ref().is_none_or(|t| {
            (across < self.classic[0] && along < self.classic[1]) || t.holds(across, along)
        })
    }
}

/// The [`TableGaps`] of library layer `lib`, whose wires are `horizontal` or not, between the
/// two shapes of `b`. `None` when the layer has no table. Each gap comes from the table of its
/// own axis. Shapes apart along both axes have a run length below 0 on both: they keep the
/// distance that either axis asks for, and the windows of a negative run length.
pub(crate) fn table_gaps<'t>(
    tech: &'t Tech,
    lib: usize,
    horizontal: bool,
    b: &Beside,
) -> Option<TableGaps<'t>> {
    let along = Axis::along(horizontal);
    let pair = |axis: Axis, run: Option<i64>| {
        let (span, edge) = if axis == along {
            (b.along, b.edge[1])
        } else {
            (b.across, b.edge[0])
        };
        SpacingPair {
            span,
            run,
            edge,
            mask: b.mask,
            ..SpacingPair::unknown(axis, b.width[0], b.width[1])
        }
    };
    let side = pair(along.other(), b.run[0]);
    let end = pair(along, b.run[1]);
    let at = |axis: Axis, run: Option<i64>| tech.table_spacing(lib, &pair(axis, run));
    let dbu = |g: i64| i32::try_from(g).unwrap_or(i32::MAX);
    let across_gap = tech.table_spacing(lib, &side)?.largest();
    let along_gap = tech.table_spacing(lib, &end)?.largest();
    let (cross, run) = (at(along.other(), Some(-1))?, at(along, Some(-1))?);
    let window = tech.maxxy_reach(lib);
    // Below every threshold of the run length a table by widths still holds its first column, as
    // a distance.
    let below = Some(-i64::from(window.max(1)));
    let beyond = at(along.other(), below)?
        .euclid
        .max(at(along, below)?.euclid);
    Some(TableGaps {
        tech,
        lib,
        side,
        end,
        last: Cell::new((0, false)),
        across: dbu(across_gap),
        along: dbu(along_gap),
        corner: cross.euclid.max(run.euclid).max(beyond),
        windows: [[dbu(cross.maxxy), window], [window, dbu(run.maxxy)]],
    })
}

/// The gaps along x and along y that a via pad keeps free to a shape.
pub(crate) struct PadGaps<'t> {
    keep: Keep<'t>,
    horizontal: bool,
}

impl PadGaps<'_> {
    /// The gaps along x and along y from which nothing is marked.
    pub fn most(&self) -> (i32, i32) {
        let [across, along] = self.keep.most();
        if self.horizontal {
            (along, across)
        } else {
            (across, along)
        }
    }

    /// Whether the gaps `x` and `y`, inside [`PadGaps::most`], are too small.
    #[inline]
    pub fn holds(&self, x: i32, y: i32) -> bool {
        if self.horizontal {
            self.keep.holds(y, x)
        } else {
            self.keep.holds(x, y)
        }
    }
}

/// What a via pad `pad` on library layer `lib` keeps free to the metal `rect`. The pad may be
/// joined to a wire of the layer, so its length along the wires is not known.
pub(crate) fn pad_gaps(
    tech: &Tech,
    lib: usize,
    horizontal: bool,
    (pad, pad_mask): (Rect, Mask),
    (rect, mask): (Rect, Mask),
) -> PadGaps<'_> {
    let pw = pad.width().min(pad.height());
    let rw = rect.width().min(rect.height());
    let s = tech.classic_spacing(lib, pw, rw, 0, true) as i32;
    let extents = |r: Rect| {
        if horizontal {
            (r.height(), r.width())
        } else {
            (r.width(), r.height())
        }
    };
    let ((pad_across, _), (across, along)) = (extents(pad), extents(rect));
    let pair = Beside {
        edge: [
            [FacingEdge::Unknown, line_end(along)],
            [line_end(pad_across), line_end(across)],
        ],
        width: [pw, rw],
        across: [Some(pad_across), Some(across)],
        along: [None, None],
        run: [Some(along), Some(pad_across.min(across))],
        mask: [pad_mask, mask],
    };
    PadGaps {
        keep: Keep {
            classic: [s, s],
            tables: table_gaps(tech, lib, horizontal, &pair),
        },
        horizontal,
    }
}

/// The room a keep-out rule with clauses wants at a line end ([`Tech::line_end_clear`]): no
/// other metal from the end up to `along` beyond it and closer than `beside` across.
#[derive(Clone, Copy)]
struct LineEndRoom {
    along: i32,
    beside: i32,
}

impl LineEndRoom {
    /// The larger of the rooms of two ends on library layer `lib`, each by its width and mask;
    /// the other shape of each is the one of the other end.
    fn of(tech: &Tech, lib: usize, a: (i64, Mask), b: (i64, Mask)) -> Option<LineEndRoom> {
        [(a, b), (b, a)]
            .into_iter()
            .filter_map(|((w, mine), (_, other))| tech.line_end_clear_of(lib, w, mine, other))
            .reduce(|x, y| (x.0.max(y.0), x.1.max(y.1)))
            .map(|(along, beside)| LineEndRoom { along, beside })
    }

    /// Whether metal at these gaps lies in the room.
    fn holds(self, across: i32, along: i32) -> bool {
        across < self.beside && (0..self.along).contains(&along)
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
    (rect, mask): (Rect, Mask),
    (pad, line_mask): (Rect, Mask),
    tech: &Tech,
    lib: usize,
    marks: &mut Marks,
    owner: u32,
    below: Option<&Grid>,
) {
    let gaps = pad_gaps(tech, lib, horizontal, (pad, line_mask), (rect, mask));
    let (sx, sy) = gaps.most();
    let across = |r: Rect| if horizontal { r.height() } else { r.width() };
    let room = LineEndRoom::of(tech, lib, (across(rect), mask), (across(pad), line_mask));
    let (rx, ry) = room.map_or((sx, sy), |r| {
        if horizontal {
            (sx.max(r.along), sy.max(r.beside))
        } else {
            (sx.max(r.beside), sy.max(r.along))
        }
    });
    let (x0, x1) = (rect.lo.x - rx - pad.hi.x, rect.hi.x + rx - pad.lo.x);
    let (y0, y1) = (rect.lo.y - ry - pad.hi.y, rect.hi.y + ry - pad.lo.y);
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
        // The pad takes the mask of its line: the lines of the other masks have a turn of
        // their own.
        if g.mask_of(i) != line_mask {
            continue;
        }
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
            let gap_x = (rect.lo.x - (x + pad.hi.x)).max(x + pad.lo.x - rect.hi.x);
            let gap_y = (rect.lo.y - (y + pad.hi.y)).max(y + pad.lo.y - rect.hi.y);
            let spacing = gap_x < sx && gap_y < sy && gaps.holds(gap_x, gap_y);
            let line_end = room.is_some_and(|r| {
                if horizontal {
                    r.holds(gap_y, gap_x)
                } else {
                    r.holds(gap_x, gap_y)
                }
            });
            if !spacing && !line_end {
                continue;
            }
            marks.put(slot(VIA_SPACE, site), owner);
            if x >= sx0 && x <= sx1 && y >= sy0 && y <= sy1 {
                marks.put(slot(VIA_SHORT, site), owner);
            }
        }
    }
}

#[cfg(test)]
mod mask_tests;

#[cfg(test)]
mod tests {
    use craft_core::geom::{Point, Rect};
    use craft_db::library::{Direction, Layer, LayerKind, LayerRules, Spacing, SpacingRule};
    use sc_drc::Tech;

    use super::{
        Div, EMPTY, FIXED, HELD, Kit, LayerInfo, LayerUse, MANY, PairVia, WindowGraph, add,
    };

    #[test]
    fn a_mark_of_two_nets_is_many_and_one_that_meets_a_fixed_owner_stays_fixed() {
        let merged = |first: u32, then: &[u32]| {
            let mut m = first;
            for &o in then {
                add(&mut m, o);
            }
            m
        };
        assert_eq!(merged(EMPTY, &[5]), 5);
        assert_eq!(merged(5, &[5]), 5, "the same net");
        assert_eq!(merged(5, &[7]), MANY, "two nets");
        assert_eq!(merged(5, &[HELD]), MANY, "a member and a held net");
        assert_eq!(merged(HELD, &[HELD]), HELD);
        assert_eq!(merged(EMPTY, &[FIXED]), FIXED);
        assert_eq!(merged(5, &[FIXED]), FIXED, "a net then a fixed owner");
        assert_eq!(merged(FIXED, &[5]), FIXED, "a fixed owner then a net");
        assert_eq!(merged(MANY, &[FIXED]), FIXED, "two nets then a fixed owner");
        assert_eq!(merged(FIXED, &[5, 7, HELD]), FIXED);
    }

    #[test]
    fn the_reciprocal_division_equals_division_for_every_divisor_and_the_edges_of_u32() {
        // Multiples of the divisor, the values next to them and the ends of the range are where
        // a reciprocal rounded the wrong way is off by one.
        let large = [
            1 << 31,
            u32::MAX,
            (1 << 31) - 1,
            4_294_967_291,
            65_537,
            1_000_003,
        ];
        for d in (1..=300u32).chain(large) {
            let div = Div::new(d);
            let mut ns = vec![
                0,
                1,
                u32::MAX,
                u32::MAX - 1,
                u32::MAX / d * d,
                (u32::MAX / d * d).saturating_sub(1),
            ];
            for q in [1u32, 2, 3, 7, 100, 4095, 65_535, 1 << 20, 1 << 27] {
                let m = q.saturating_mul(d);
                ns.extend([m.saturating_sub(1), m, m.saturating_add(1)]);
            }
            for n in ns {
                assert_eq!(div.quot(n), n / d, "{n} / {d}");
            }
        }
    }

    #[test]
    #[should_panic(expected = "division by zero")]
    fn a_division_by_zero_is_refused() {
        let _ = Div::new(0);
    }

    fn rect(x0: i32, y0: i32, x1: i32, y1: i32) -> Rect {
        Rect {
            lo: Point { x: x0, y: y0 },
            hi: Point { x: x1, y: y1 },
        }
    }

    /// The layers of the tests and their empty rules.
    fn tech_layers() -> (Vec<Layer>, Vec<LayerRules>) {
        let l = |name: &str, kind, direction| Layer {
            masks: None,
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
        ];
        (layers, vec![LayerRules::default(); 3])
    }

    /// A graph of `m1` (horizontal, wrong-way steps on) over `m2` with plain spacing 100 on both
    /// and tracks every 200 from 100 in a die of 2000, with the terminals `points` on `m1`; `f`
    /// reads it.
    fn with_wrong_way<T>(points: &[(i32, i32)], f: impl FnOnce(&Kit<'_>, WindowGraph) -> T) -> T {
        with_wrong_way_forced(points, &[], f)
    }

    /// [`with_wrong_way`] with the lines `forced` on `m2` (the coordinates a point made).
    fn with_wrong_way_forced<T>(
        points: &[(i32, i32)],
        forced: &[i32],
        f: impl FnOnce(&Kit<'_>, WindowGraph) -> T,
    ) -> T {
        with_wrong_way_rules(|_| {}, points, forced, f)
    }

    /// [`with_wrong_way_forced`] with what `set` sets in the rules.
    fn with_wrong_way_rules<T>(
        set: impl FnOnce(&mut [LayerRules]),
        points: &[(i32, i32)],
        forced: &[i32],
        f: impl FnOnce(&Kit<'_>, WindowGraph) -> T,
    ) -> T {
        let (layers, mut rules) = tech_layers();
        set(&mut rules);
        for r in [0, 2] {
            rules[r].spacing.push(Spacing {
                min: 100,
                rule: SpacingRule::Plain,
            });
        }
        let t = Tech::new(&layers, &rules, 1000, 1).0;
        let tracks: Vec<i32> = (0..10).map(|k| 100 + 200 * k).collect();
        let info = |lib, horizontal, wrong_way| LayerInfo {
            lib,
            horizontal,
            width: 100,
            tracks: tracks.clone(),
            layer_pitch: 200,
            wrong_way,
        };
        let xs: Vec<i32> = vec![0, 2000];
        let pad = rect(-50, -50, 50, 50);
        let kit = Kit {
            layers: vec![info(0, true, true), info(2, false, false)],
            pairs: vec![PairVia {
                via: 0,
                cut_lib: 1,
                bottom: pad,
                cut: rect(-30, -30, 30, 30),
                top: pad,
            }],
            xs: &xs,
            ys: &xs,
            pitch: 200,
            tech: &t,
            extent: 0,
            masks: &crate::masks::NO_MASKS,
        };
        let uses: Vec<LayerUse> = (0..2)
            .map(|l| LayerUse {
                forced: if l == 1 { forced.to_vec() } else { Vec::new() },
                coords: Vec::new(),
            })
            .collect();
        let mut g = WindowGraph::build(&kit, rect(0, 0, 2000, 2000), (0, 0), (1, 1), &uses);
        for &(x, y) in points {
            g.terminal(&kit, 0, Point { x, y }, 7);
        }
        g.finish(&kit);
        f(&kit, g)
    }

    #[test]
    fn a_line_made_for_the_coordinate_of_a_point_is_no_way_across_and_its_own_line_is() {
        let (layers, rules) = tech_layers();
        let t = Tech::new(&layers, &rules, 1000, 1).0;
        let tracks: Vec<i32> = (0..10).map(|k| 100 + 200 * k).collect();
        let info = |lib, horizontal| LayerInfo {
            lib,
            horizontal,
            width: 100,
            tracks: tracks.clone(),
            layer_pitch: 200,
            wrong_way: false,
        };
        let xs: Vec<i32> = vec![0, 2000];
        let pad = rect(-50, -50, 50, 50);
        let kit = Kit {
            layers: vec![info(0, true), info(2, false)],
            pairs: vec![PairVia {
                via: 0,
                cut_lib: 1,
                bottom: pad,
                cut: rect(-30, -30, 30, 30),
                top: pad,
            }],
            xs: &xs,
            ys: &xs,
            pitch: 200,
            tech: &t,
            extent: 0,
            masks: &crate::masks::NO_MASKS,
        };
        // A point at (350, 550) on `m1` (horizontal): its row 550 on `m1` and its column 350 on `m2`.
        let uses = vec![
            LayerUse {
                forced: vec![550],
                coords: Vec::new(),
            },
            LayerUse {
                forced: vec![350],
                coords: Vec::new(),
            },
        ];
        let mut g = WindowGraph::build(&kit, rect(0, 0, 2000, 2000), (0, 0), (1, 1), &uses);
        let row = g.grids[0].lines.binary_search(&550).unwrap();
        let col = g.grids[1].lines.binary_search(&350).unwrap();
        assert!(g.grids[0].off_track[row] && g.grids[1].off_track[col]);
        // Before the point is made, neither is usable; the point makes its own row usable only.
        assert!(!g.grids[0].usable[row] && !g.grids[1].usable[col]);
        let n = g.terminal(&kit, 0, Point { x: 350, y: 550 }, 0).unwrap();
        assert!(g.grids[0].usable[row]);
        assert!(!g.grids[1].usable[col]);
        // The point is a crossing, and a via at it can be forbidden.
        assert_eq!(g.point_of(&kit, n), (0, Point { x: 350, y: 550 }));
        let up = g.grid_node(&kit, 1, Point { x: 350, y: 550 }).unwrap();
        assert!(g.via_ok(n as usize) && g.via_ok(up as usize));
        // A point on layer 1 prices the via up (the site on layer 1) and the via down (the site
        // on layer 0).
        g.forbid_vias_at(&kit, 1, Point { x: 350, y: 550 });
        assert!(!g.via_ok(n as usize) && !g.via_ok(up as usize));
    }

    #[test]
    fn a_spacing_table_marks_a_wrong_way_step_on_the_axis_it_is_for() {
        use craft_db::library::{
            RoutingSpacingTable, RoutingTableKind, SpanLengthRow, SpanLengthTable,
        };
        // The step from y = 500 to 700 at x = 700 is the metal 650..750 by 450..750; plain
        // spacing is 100. `m1` is horizontal: the table is for gaps along y, or with
        // `WRONGDIRECTION` along x.
        let marked = |wrong_direction, r: Rect| {
            let table = RoutingSpacingTable {
                wrong_direction,
                same_mask: false,
                except_eol: None,
                kind: RoutingTableKind::DirectionalSpanLength(SpanLengthTable {
                    exact_span_lengths: Vec::new(),
                    prl: vec![0],
                    rows: vec![SpanLengthRow {
                        span_length: 0,
                        allowance: None,
                        exact_self: None,
                        eol: None,
                        spacing: vec![300],
                    }],
                }),
            };
            let set = |rules: &mut [LayerRules]| rules[0].routing_spacing_tables = vec![table];
            with_wrong_way_rules(set, &[], &[], |kit, mut g| {
                g.mark_metal(kit, 0, r, 5);
                ww_mark(&g, |m| &m.space, 500, 700) == 5
            })
        };
        let above = |gap| rect(650, 750 + gap, 750, 900 + gap);
        let beside = |gap| rect(750 + gap, 560, 900 + gap, 640);
        assert!(marked(false, above(299)));
        assert!(!marked(false, above(300)));
        assert!(!marked(false, beside(100)));
        assert!(marked(true, beside(299)));
        assert!(!marked(true, beside(300)));
        assert!(!marked(true, above(100)));
    }

    /// A via site counts the metal of its pad as long as the line end enclosures make it.
    #[test]
    fn a_line_end_enclosure_keeps_via_sites_farther_from_metal() {
        // Metal from x = 1100 on the row 500: the pad of a via at x = 900 ends 150 from it,
        // and 70 from it when it is 100 past the cut.
        let marked = |enclosure: Option<i32>| {
            let set = |rules: &mut [LayerRules]| {
                rules[0].eol_enclosures.extend(enclosure.map(|e| {
                    craft_db::library::EolEnclosure {
                        eol_width: 120,
                        mask: None,
                        cut_within: None,
                        except_no_cut: None,
                        cut_class: None,
                        side: None,
                        need: craft_db::library::EolEnclosureNeed::Spacings(vec![(0, e)]),
                    }
                }));
            };
            with_wrong_way_rules(set, &[], &[], |kit, mut g| {
                g.mark_metal(kit, 0, rect(1100, 450, 1300, 550), 5);
                let gr = &g.grids[0];
                let i = gr.lines.binary_search(&500).unwrap();
                let c = gr.coords.binary_search(&900).unwrap();
                g.marks.via_space[gr.base as usize + i * gr.coords.len() + c] == 5
            })
        };
        assert!(!marked(None));
        assert!(!marked(Some(20)));
        assert!(marked(Some(100)));
    }

    /// The space mark of the wire step of `m1` on track `y` from `x`.
    fn wire_mark(g: &WindowGraph, y: i32, x: i32) -> u32 {
        let gr = &g.grids[0];
        let i = gr.lines.binary_search(&y).unwrap();
        let c = gr.coords.binary_search(&x).unwrap();
        g.marks.wire_space[gr.base as usize + i * gr.coords.len() + c]
    }

    #[test]
    fn a_keep_out_with_clauses_marks_the_wire_steps_ahead_of_a_line_end() {
        use craft_db::library::{EolKeepOut, KeepOutClauses, KeepOutWay};
        // Metal from x = 1100 on the row 500, a line end 100 wide at its left. The step from
        // x = 700 ends 150 short of it; the step from 500 ends 350 short of it.
        let corners = std::cell::Cell::new(false);
        let marked_by = |low: i32, forward: i32, side: i32, clauses: KeepOutClauses, y, x| {
            let set = |rules: &mut [LayerRules]| {
                rules[0].eol_keepout.push(EolKeepOut {
                    eol_width: 120,
                    backward: 0,
                    side,
                    forward,
                    except_within: None,
                    corner_only: corners.get(),
                    mask: None,
                    clauses: clauses.clone(),
                });
            };
            with_wrong_way_rules(set, &[], &[], |kit, mut g| {
                g.mark_metal(kit, 0, rect(1100, low, 1300, low + 100), 5);
                wire_mark(&g, y, x) == 5
            })
        };
        let marked = |forward, side, clauses, y, x| marked_by(450, forward, side, clauses, y, x);
        let same = || KeepOutClauses {
            except_same_metal: true,
            ..KeepOutClauses::default()
        };
        // Without a clause the router adds no mark.
        assert!(!marked(200, 10, KeepOutClauses::default(), 500, 700));
        assert!(marked(200, 10, same(), 500, 700));
        assert!(!marked(200, 10, same(), 500, 500));
        assert!(!marked(150, 10, same(), 500, 700));
        assert!(marked(151, 10, same(), 500, 700));
        // The next row is 100 across.
        assert!(!marked(200, 100, same(), 700, 700));
        assert!(marked(200, 101, same(), 700, 700));
        // Metal from 470 leaves that row 80 across, inside the plain spacing: the room beside
        // the line end decides about the step 150 ahead.
        assert!(!marked_by(470, 200, 80, same(), 700, 700));
        assert!(marked_by(470, 200, 81, same(), 700, 700));
        // Neither the metal nor a wire has a line end that the rule takes.
        let long = KeepOutClauses {
            lower_width: Some(101),
            ..same()
        };
        assert!(!marked(200, 10, long, 500, 700));
        let right = KeepOutClauses {
            way: Some(KeepOutWay::RightWayOnly),
            ..same()
        };
        assert!(!marked(200, 10, right, 500, 700));
        // Of a rule about corners the room is ahead only: a wire on the next row may pass.
        corners.set(true);
        assert!(marked(200, 101, same(), 500, 700));
        assert!(!marked(200, 101, same(), 700, 700));
        assert!(!marked_by(470, 200, 81, same(), 700, 700));
    }

    /// Whether the space mark of the wire step of `m1` from (500, 500) to (700, 500), the metal
    /// 450..750 by 450..550, is set by `metal`, with the one `table` on `m1` (plain spacing 100).
    fn step_marked(table: &craft_db::library::RoutingSpacingTable, metal: Rect) -> bool {
        let set = |rules: &mut [LayerRules]| rules[0].routing_spacing_tables = vec![table.clone()];
        with_wrong_way_rules(set, &[], &[], |kit, mut g| {
            g.mark_metal(kit, 0, metal, 5);
            wire_mark(&g, 500, 500) == 5
        })
    }

    /// A `PARALLELRUNLENGTH` table of one width and one run length column.
    fn one_column(
        wrong_direction: bool,
        length: i32,
        spacing: i32,
    ) -> craft_db::library::RoutingSpacingTable {
        use craft_db::library::{RoutingSpacingTable, RoutingTableKind};
        RoutingSpacingTable {
            wrong_direction,
            same_mask: false,
            except_eol: None,
            kind: RoutingTableKind::ParallelRunLength {
                lengths: vec![length],
                widths: vec![0],
                spacing: vec![spacing],
                except_within: vec![None],
            },
        }
    }

    #[test]
    fn a_spacing_along_the_wires_leaves_the_tracks_beside_a_wire_open() {
        // 300 along the wires; across them only the plain spacing 100.
        let t = one_column(true, 0, 300);
        // Beside the step (overlapping it along the wires): 101 across is free.
        assert!(!step_marked(&t, rect(500, 651, 700, 751)));
        // Ahead of the step on its track: 299 is too close, 300 is not.
        assert!(step_marked(&t, rect(750 + 299, 450, 1400, 550)));
        assert!(!step_marked(&t, rect(750 + 300, 450, 1400, 550)));
    }

    #[test]
    fn shapes_apart_along_both_axes_keep_the_spacing_of_the_corner() {
        // Apart along both axes the distance between the shapes is held to 300: the gaps
        // (180, 240) are 300 apart, (179, 240) less. Across the wires and along them the
        // corner is the same.
        let t = one_column(true, 0, 300);
        let at = |ga: i32, gb: i32| rect(750 + gb, 550 + ga, 1600, 1000);
        assert!(!step_marked(&t, at(180, 240)));
        assert!(step_marked(&t, at(179, 240)));
        assert!(!step_marked(&t, at(240, 180)));
        assert!(step_marked(&t, at(240, 179)));
        // Inside the square of the spacing but outside the circle: free.
        assert!(!step_marked(&t, at(250, 250)));
        // The checker says the same about the two layouts.
        let set = |ga: i32, gb: i32| {
            let (layers, mut rules) = tech_layers();
            rules[0].routing_spacing_tables = vec![t.clone()];
            let tech = Tech::new(&layers, &rules, 1000, 1).0;
            spacing_violations(tech, rect(450, 450, 750, 550), at(ga, gb))
        };
        assert_eq!(set(180, 240), 0);
        assert_eq!(set(179, 240), 1);
    }

    #[test]
    fn a_negative_run_length_keeps_its_window_about_the_corner() {
        // Run length -50: the edges reach 50 further, and inside that window 300 is asked.
        let t = one_column(true, -50, 300);
        let at = |ga: i32, gb: i32| rect(750 + gb, 550 + ga, 1600, 1000);
        // Along the wires (`WRONGDIRECTION`): a gap of 299 with the other gap below 50.
        assert!(step_marked(&t, at(49, 299)));
        assert!(!step_marked(&t, at(50, 299)));
        assert!(!step_marked(&t, at(49, 300)));
        // The table is not for gaps across the wires.
        assert!(!step_marked(&t, at(299, 49)));
        let t = one_column(false, -50, 300);
        assert!(step_marked(&t, at(299, 49)));
        assert!(!step_marked(&t, at(299, 50)));
        assert!(!step_marked(&t, at(300, 49)));
    }

    /// A `DIRECTIONALSPANLENGTH` table of one row above the span length 0: 400 between shapes
    /// with a parallel run, but for what `set` changes.
    fn one_row(
        set: impl FnOnce(&mut craft_db::library::SpanLengthTable),
    ) -> craft_db::library::RoutingSpacingTable {
        use craft_db::library::{
            RoutingSpacingTable, RoutingTableKind, SpanLengthRow, SpanLengthTable,
        };
        let mut t = SpanLengthTable {
            exact_span_lengths: Vec::new(),
            prl: vec![0],
            rows: vec![SpanLengthRow {
                span_length: 0,
                allowance: None,
                exact_self: None,
                eol: None,
                spacing: vec![400],
            }],
        };
        set(&mut t);
        RoutingSpacingTable {
            wrong_direction: false,
            same_mask: false,
            except_eol: None,
            kind: RoutingTableKind::DirectionalSpanLength(t),
        }
    }

    /// Asserts for gaps beside the wire step that the marks and the checker take exactly the
    /// gaps of `legal`, tested at each and one DBU about it, from 101 on.
    fn holes(table: &craft_db::library::RoutingSpacingTable) {
        // The step is 450..550 across; a long wire of width 100 beside it, `gap` above.
        let above = |gap: i32| rect(100, 550 + gap, 1100, 650 + gap);
        for (gap, legal) in [
            (149, false),
            (199, false),
            (200, true),
            (201, false),
            (399, false),
            (400, true),
        ] {
            assert_eq!(step_marked(table, above(gap)), !legal, "gap {gap}");
            let (layers, mut rules) = tech_layers();
            rules[0].routing_spacing_tables = vec![table.clone()];
            let tech = Tech::new(&layers, &rules, 1000, 1).0;
            let found = spacing_violations(tech, rect(100, 450, 1100, 550), above(gap));
            assert_eq!(found == 0, legal, "checker at gap {gap}");
        }
    }

    #[test]
    fn an_exact_spacing_of_a_row_is_open_and_the_gaps_about_it_are_not() {
        use craft_db::library::SpanAllowance;
        holes(&one_row(|t| {
            t.rows[0].allowance = Some(SpanAllowance::Exact(200));
        }));
    }

    #[test]
    fn an_exact_spacing_of_a_row_to_itself_is_open() {
        holes(&one_row(|t| t.rows[0].exact_self = Some(200)));
    }

    #[test]
    fn an_exact_spacing_between_two_span_lengths_is_open() {
        use craft_db::library::ExactSpanLength;
        holes(&one_row(|t| {
            t.exact_span_lengths = vec![ExactSpanLength {
                from: 100,
                to: 100,
                prl: None,
                spacing: vec![200],
            }];
        }));
    }

    /// Whether the checker finds the metal of the step of [`step_marked`] and `metal` too close.
    fn step_checked(table: &craft_db::library::RoutingSpacingTable, metal: Rect) -> bool {
        let (layers, mut rules) = tech_layers();
        rules[0].routing_spacing_tables = vec![table.clone()];
        let tech = Tech::new(&layers, &rules, 1000, 1).0;
        spacing_violations(tech, rect(450, 450, 750, 550), metal) > 0
    }

    /// Metal `ga` across the wires and `gb` along them from the step of [`step_marked`]. It is
    /// 100 wide across, as the step.
    fn diagonal(ga: i32, gb: i32) -> Rect {
        rect(750 + gb, 550 + ga, 1600, 650 + ga)
    }

    #[test]
    fn an_exact_gap_stays_open_past_the_end_of_a_shape() {
        use craft_db::library::{ExactSpanLength, SpanAllowance};
        // 400 from a run length of -80, or exactly 200, given in each of the three forms.
        let tables = [
            one_row(|t| t.rows[0].allowance = Some(SpanAllowance::Exact(200))),
            one_row(|t| t.rows[0].exact_self = Some(200)),
            one_row(|t| {
                t.exact_span_lengths = vec![ExactSpanLength {
                    from: 100,
                    to: 100,
                    prl: Some(-80),
                    spacing: vec![200],
                }];
            }),
        ];
        for (k, mut t) in tables.into_iter().enumerate() {
            let craft_db::library::RoutingTableKind::DirectionalSpanLength(s) = &mut t.kind else {
                unreachable!()
            };
            s.prl = vec![-80];
            for (ga, gb, held) in [
                (200, 30, false),
                (199, 30, true),
                (201, 30, true),
                (399, 79, true),
                (400, 30, false),
                (201, 80, false),
            ] {
                assert_eq!(step_marked(&t, diagonal(ga, gb)), held, "{k}: {ga}, {gb}");
                assert_eq!(step_checked(&t, diagonal(ga, gb)), held, "{k}: {ga}, {gb}");
            }
        }
    }

    #[test]
    fn past_the_end_of_a_shape_the_column_of_the_run_length_counts() {
        // 150 from a run length of -90, 300 from one of -40.
        let t = one_row(|t| {
            t.prl = vec![-90, -40];
            t.rows[0].spacing = vec![150, 300];
        });
        for (ga, gb, held) in [
            (299, 39, true),
            (300, 39, false),
            (299, 40, false),
            (149, 89, true),
            (150, 40, false),
            (149, 90, false),
        ] {
            assert_eq!(step_marked(&t, diagonal(ga, gb)), held, "{ga}, {gb}");
            assert_eq!(step_checked(&t, diagonal(ga, gb)), held, "{ga}, {gb}");
        }
    }

    #[test]
    fn the_marks_past_the_end_of_a_shape_equal_the_checker() {
        use craft_db::library::{ExactSpanLength, RoutingTableKind, SpanAllowance};
        let columns = |t: &mut craft_db::library::SpanLengthTable| {
            t.prl = vec![-120, -50];
            t.rows[0].spacing = vec![180, 320];
        };
        // The exact spacing holds from -70 only, so the gaps along the wires have a hole.
        let hole = one_row(|t| {
            columns(t);
            t.exact_span_lengths = vec![ExactSpanLength {
                from: 100,
                to: 100,
                prl: Some(-70),
                spacing: vec![110, 160, 250],
            }];
        });
        let row = one_row(|t| {
            columns(t);
            t.rows[0].allowance = Some(SpanAllowance::Exact(160));
        });
        let mut within = one_column(false, -60, 300);
        let RoutingTableKind::ParallelRunLength { except_within, .. } = &mut within.kind else {
            unreachable!()
        };
        *except_within = vec![Some((150, 200))];
        let mut round = one_column(false, 0, 300);
        let RoutingTableKind::ParallelRunLength { except_within, .. } = &mut round.kind else {
            unreachable!()
        };
        *except_within = vec![Some((150, 200))];
        let along = one_column(true, -60, 300);
        let gaps = [
            1, 49, 50, 69, 70, 71, 109, 110, 111, 119, 120, 149, 150, 160, 161, 179, 180, 199, 200,
            249, 250, 299, 300, 319, 320,
        ];
        for (name, t) in [
            ("hole", hole),
            ("row", row),
            ("within", within),
            ("round", round),
            ("along", along),
        ] {
            let mut held = 0;
            for ga in gaps {
                for gb in gaps {
                    let marked = step_marked(&t, diagonal(ga, gb));
                    // A mark keeps the rectangle of the classic spacing, the checker its circle.
                    if ga < 100 && gb < 100 {
                        assert!(marked, "{name}: {ga}, {gb}");
                        continue;
                    }
                    let want = step_checked(&t, diagonal(ga, gb));
                    assert_eq!(marked, want, "{name}: {ga}, {gb}");
                    held += usize::from(want);
                }
            }
            assert!(held > 0, "{name}");
        }
    }

    #[test]
    fn a_table_that_excepts_a_narrow_line_end_does_not_hold_it_back() {
        // 300 along the wires, but not for a line end narrower than `eol`. The end of a wire of
        // width 100 is one for 101 and not for 100.
        let ahead = rect(750 + 200, 450, 1400, 550);
        let with = |eol| {
            let mut t = one_column(true, 0, 300);
            t.except_eol = Some(eol);
            t
        };
        assert!(!step_marked(&with(101), ahead));
        assert!(step_marked(&with(100), ahead));
        // Beside the step the side of a short shape faces it: 100 long, a line end for 101; a
        // long one is none.
        let mut t = one_column(false, 0, 300);
        t.except_eol = Some(101);
        assert!(!step_marked(&t, rect(550, 700, 650, 800)));
        assert!(step_marked(&t, rect(500, 700, 700, 800)));
    }

    /// The metal spacing violations between two shapes of two nets on `m1`.
    fn spacing_violations(tech: Tech, a: Rect, b: Rect) -> usize {
        use sc_drc::{Class, Engine, Owner, Partition, Rule, Scope, Shape};
        let shape = |owner, rect| Shape {
            layer: 0,
            owner: Owner::Net(owner),
            rect,
            class: Class::Routed,
            mask: None,
        };
        let (e, _) = Engine::build(tech, vec![shape(1, a), shape(2, b)], Scope::Routed).unwrap();
        sc_drc::check_full(&e, Partition::Adaptive)
            .unwrap()
            .iter()
            .filter(|v| v.rule == Rule::MetalSpacing)
            .count()
    }

    /// The mark of the wrong-way step of `m1` at `x` from track `y` to the next kept track.
    fn ww_mark(g: &WindowGraph, which: fn(&super::WwMarks) -> &Vec<u32>, y: i32, x: i32) -> u32 {
        let gr = &g.grids[0];
        let i = gr.lines.binary_search(&y).unwrap();
        let c = gr.coords.binary_search(&x).unwrap();
        let k = gr.ww_at[c];
        assert_ne!(k, super::NONE, "no step at x = {x}");
        which(&g.marks.ww[0])[i * gr.ww.len() + k as usize]
    }

    #[test]
    fn wrong_way_steps_lie_on_every_track_of_the_layer_above_on_every_pair_of_lines() {
        // The tracks of `m2` are x = 100, 300, ..., 1900: ten coordinates, a step at each on
        // every pair of neighbouring lines of `m1`.
        with_wrong_way(&[(700, 500)], |_, g| {
            assert_eq!(g.grids[0].ww.len(), 10);
            assert!((0..90).all(|s| g.grids[0].ww_has(s)));
        });
    }

    #[test]
    fn a_terminal_off_the_tracks_has_a_wrong_way_step_at_its_own_coordinate_for_its_net_only() {
        // The point lies at x = 750, no track of `m2`; its own line on `m2` is made for it.
        with_wrong_way_forced(&[(750, 500)], &[750], |_, g| {
            let gr = &g.grids[0];
            let c = gr.coords.binary_search(&750).unwrap();
            let k = gr.ww_at[c];
            assert_ne!(k, super::NONE, "no step at the coordinate of the point");
            assert!(gr.ww_priv[k as usize]);
            assert_eq!(gr.ww_own, [(k, 7)]);
            let on = |y: i32| {
                let i = gr.lines.binary_search(&y).unwrap();
                gr.ww_has(i * gr.ww.len() + k as usize)
            };
            // The pairs within `OWN_NEAR` lines of the row of the point have it, the ones
            // further out do not.
            assert!(on(100) && on(300) && on(500) && on(700) && on(1100));
            assert!(!on(1300));
            // The steps at tracks stay public.
            assert!(!gr.ww_priv[gr.ww_at[gr.coords.binary_search(&100).unwrap()] as usize]);
        });
        // An alternate point far from every terminal has a step of its own near its own row only.
        with_wrong_way_forced(&[(750, 500)], &[750, 1550], |kit, mut g| {
            g.own_point(kit, 0, Point { x: 1550, y: 900 }, 7);
            g.finish(kit);
            let gr = &g.grids[0];
            let c = gr.coords.binary_search(&1550).unwrap();
            let k = gr.ww_at[c];
            assert_ne!(k, super::NONE);
            assert_eq!(gr.ww_own.len(), 2);
            let on = |y: i32| {
                let i = gr.lines.binary_search(&y).unwrap();
                gr.ww_has(i * gr.ww.len() + k as usize)
            };
            assert!(on(100) && on(700) && on(900) && on(1500));
            assert!(!on(1700));
        });
        // A point at a track of `m2` makes no private step.
        with_wrong_way_forced(&[(700, 500)], &[], |_, g| {
            assert_eq!(g.grids[0].ww_own, Vec::new());
            assert!(g.grids[0].ww_priv.iter().all(|&p| !p));
        });
    }

    #[test]
    fn a_wrong_way_step_is_a_short_with_metal_it_meets_and_not_with_metal_one_dbu_apart() {
        with_wrong_way(&[], |kit, mut g| {
            // The step from y = 500 to 700 at x = 700 is the metal 650..750 by 450..750. Another
            // owner's shape that touches its right edge shorts it.
            g.mark_metal(kit, 0, rect(750, 560, 900, 640), 5);
            assert_eq!(ww_mark(&g, |m| &m.short, 500, 700), 5);
            // The step at x = 500 is 200 away, and the pair 300-500 ends 10 under the shape:
            // spacing, no short.
            assert_eq!(ww_mark(&g, |m| &m.short, 500, 500), super::EMPTY);
            assert_eq!(ww_mark(&g, |m| &m.short, 300, 700), super::EMPTY);
            assert_eq!(ww_mark(&g, |m| &m.space, 300, 700), 5);
        });
        with_wrong_way(&[], |kit, mut g| {
            // One DBU further right the shape no longer touches the step.
            g.mark_metal(kit, 0, rect(751, 560, 900, 640), 5);
            assert_eq!(ww_mark(&g, |m| &m.short, 500, 700), super::EMPTY);
            assert_eq!(ww_mark(&g, |m| &m.space, 500, 700), 5);
        });
    }

    #[test]
    fn a_wrong_way_step_is_marked_for_spacing_inside_the_distance_and_not_at_it() {
        // Plain spacing 100: a shape whose left edge is 100 from the step's right edge (750)
        // is legal, one DBU closer is not.
        with_wrong_way(&[], |kit, mut g| {
            g.mark_metal(kit, 0, rect(850, 560, 1000, 640), 5);
            assert_eq!(ww_mark(&g, |m| &m.space, 500, 700), super::EMPTY);
        });
        with_wrong_way(&[], |kit, mut g| {
            g.mark_metal(kit, 0, rect(849, 560, 1000, 640), 5);
            assert_eq!(ww_mark(&g, |m| &m.space, 500, 700), 5);
            assert_eq!(ww_mark(&g, |m| &m.space, 500, 500), super::EMPTY);
        });
        // Beyond the end of the step across the tracks: the step 500 to 700 ends at 750.
        with_wrong_way(&[], |kit, mut g| {
            g.mark_metal(kit, 0, rect(650, 850, 750, 900), 5);
            assert_eq!(ww_mark(&g, |m| &m.space, 500, 700), super::EMPTY);
        });
        with_wrong_way(&[], |kit, mut g| {
            g.mark_metal(kit, 0, rect(650, 849, 750, 900), 5);
            assert_eq!(ww_mark(&g, |m| &m.space, 500, 700), 5);
        });
    }
}
