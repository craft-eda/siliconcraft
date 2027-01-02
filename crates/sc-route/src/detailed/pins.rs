//! The pin nodes of a window: one node per access point with a via, below the grid node it
//! lands on. The access via is the edge between the pin node and the grid node, as
//! in the detailed router of the reference flow (`FlexDR_init.cpp`, `FlexGridGraph.cpp`: the
//! layer below the routing layers is a layer of the graph, and the via up from it is priced at
//! its node like any other via).
//!
//! **Nodes.** A pin node has the id `n_nodes + k`; the
//! grid keeps its ids. Sparse: the window holds one per access point of its terminals, 136 bytes
//! each, 16 more of index, and the marks 12 more.
//!
//! **Marks.** The three pads of the via of a pin node (bottom, cut, top) are marked by the metal
//! and cuts of the nets that lie within the spacing of them (`short`: touching or overlapping,
//! `space`: closer than the spacing) and by metal of the same net across a gap under the
//! spacing (`gap`). Fixed shapes (pins, supply wiring, obstructions) are not marks of a pin node:
//! the analysis of the access points checked the via against them already. A mark is a pure
//! function of the shape and its owner, so it does not depend on the order the shapes come in.

#![allow(
    clippy::many_single_char_names,
    clippy::cast_possible_truncation,
    reason = "the notation of the graph; indexes below 2^31 inside one window"
)]

use std::collections::{BTreeMap, BTreeSet};

use craft_core::geom::{Point, Rect};
use craft_core::mask::Mask;

use super::graph::{
    EMPTY, Kit, PIN_SHORT, PIN_SPACE, PadGaps, WindowGraph, is_block, is_fixed, pad_gaps, slot,
};
use super::window::via_pad;
use super::{DetailedInput, Terminal};

/// One pad of the access via of a pin node: the library layer and the rectangle at the point.
#[derive(Clone, Copy, Debug)]
pub(super) struct PinPad {
    pub lib: u16,
    pub rect: Rect,
    /// The mask of the pad; `None` on a layer without masks.
    pub mask: Mask,
}

/// An access point of the window with its via.
#[derive(Clone, Copy, Debug)]
pub(super) struct PinNode {
    pub at: Point,
    /// The via, an index into the vias of the input.
    pub via: u32,
    /// The owner of the shapes of the net the point belongs to.
    pub net: u32,
    /// The layer of the range the via lands on.
    pub layer: u8,
    /// The grid node above the via.
    pub node: u32,
    /// The point is off the tracks of the layer it lands on or of the layer it leaves.
    pub off_grid: bool,
    pub bottom: Option<PinPad>,
    pub cut: Option<PinPad>,
    pub top: Option<PinPad>,
}

/// The marks of one pin node, in the form of the marks of a via site.
#[derive(Clone, Copy, Debug)]
pub(super) struct PinMark {
    pub short: u32,
    pub space: u32,
}

impl PinMark {
    const EMPTY: PinMark = PinMark {
        short: EMPTY,
        space: EMPTY,
    };
}

/// Side of a bin of the lookup of the pin nodes by point.
const BIN: i32 = 1024;

/// The bin of a coordinate.
#[inline]
fn bin(v: i32) -> i32 {
    v.div_euclid(BIN)
}

/// The pin nodes of a window, binned by their point in both axes for the lookup of the nodes near
/// a shape.
#[derive(Clone, Debug, Default)]
pub(super) struct PinTable {
    pub nodes: Vec<PinNode>,
    /// The pin nodes by bin of their point (x, y), in the order they were made.
    bins: BTreeMap<(i32, i32), Vec<u32>>,
    /// The largest distance of a pad edge from the point of its pin node.
    pad_reach: i32,
    /// The pin nodes by the grid node above them, sorted.
    by_node: BTreeSet<(u32, u32)>,
    /// One bit per grid node: some pin node lies under it.
    bits: Vec<u64>,
    /// The largest halo of the technology, read on the first lookup.
    halo: Option<i32>,
}

impl PinTable {
    /// The pin node index of the access point of `net` at `at` with `via`, if made.
    pub fn find(&self, net: u32, at: Point, via: u32) -> Option<u32> {
        self.bins
            .get(&(bin(at.x), bin(at.y)))?
            .iter()
            .copied()
            .find(|&k| {
                let n = &self.nodes[k as usize];
                n.at == at && n.net == net && n.via == via
            })
    }

    /// Files pin node `k` (the last of `nodes`) in the lookups.
    fn index(&mut self, k: u32) {
        let n = self.nodes[k as usize];
        for p in [n.bottom, n.cut, n.top].into_iter().flatten() {
            let r = p.rect;
            let d = [
                n.at.x - r.lo.x,
                r.hi.x - n.at.x,
                n.at.y - r.lo.y,
                r.hi.y - n.at.y,
            ];
            self.pad_reach = d.into_iter().fold(self.pad_reach, i32::max);
        }
        self.bins
            .entry((bin(n.at.x), bin(n.at.y)))
            .or_default()
            .push(k);
        self.by_node.insert((n.node, k));
    }

    /// The library layers with a pad of some pin node that the graph has no marks for: the layer
    /// below the range and the cut between it and the first layer; `true` for a cut. Sorted.
    pub fn loose_libs(&self, kit: &Kit<'_>) -> Vec<(u16, bool)> {
        let mut out: Vec<(u16, bool)> = Vec::new();
        for n in &self.nodes {
            for (pad, cut) in [(n.bottom, false), (n.cut, true), (n.top, false)] {
                let Some(p) = pad else { continue };
                let known = kit.layers.iter().any(|x| x.lib == p.lib)
                    || kit.pairs.iter().any(|x| x.cut_lib == p.lib);
                if !known {
                    out.push((p.lib, cut));
                }
            }
        }
        out.sort_unstable();
        out.dedup();
        out
    }

    /// The pin nodes under grid node `node`.
    pub fn at_node(&self, node: u32) -> impl Iterator<Item = u32> + '_ {
        self.by_node
            .range((node, 0)..=(node, u32::MAX))
            .map(|&(_, k)| k)
    }

    /// The bytes the table holds.
    pub fn bytes(&self) -> u64 {
        (self.nodes.capacity() * std::mem::size_of::<PinNode>()
            + self.nodes.len() * (std::mem::size_of::<u32>() + 8)
            + self.by_node.len() * 2 * std::mem::size_of::<(u32, u32)>()
            + self.bits.capacity() * 8) as u64
    }
}

/// True when `v` is a track of `tracks` (sorted).
fn on_track(tracks: &[i32], v: i32) -> bool {
    tracks.binary_search(&v).is_ok()
}

impl WindowGraph {
    /// The pin node of access point `t` of net `net` (owner `id`), made on the first call. `None`
    /// for a point with no via or no grid node above it.
    pub fn add_pin(
        &mut self,
        kit: &Kit<'_>,
        input: &DetailedInput,
        id: u32,
        t: &Terminal,
    ) -> Option<u32> {
        let via = t.via?;
        let v = input.vias.get(via as usize)?;
        if let Some(k) = self.pins.find(id, t.at, via) {
            return Some(k);
        }
        let l = usize::from(t.layer);
        let node = self.grid_node(kit, l, t.at)?;
        let info = &kit.layers[l];
        let across = |horizontal: bool| if horizontal { t.at.y } else { t.at.x };
        let top_on = on_track(&info.tracks, across(info.horizontal));
        // The layer the via leaves: a layer of the range or a layer of the pins below it.
        let below = input
            .layers
            .iter()
            .chain(input.pin_layers.iter())
            .find(|x| x.lib == v.bottom);
        let bottom_on = below.is_none_or(|b| on_track(&b.tracks, across(b.horizontal)));
        let pad = |lib: u16| {
            via_pad(input, via, lib, t.at).map(|rect| PinPad {
                lib,
                rect,
                mask: input.masks.pad(lib, t.at),
            })
        };
        let k = self.pins.nodes.len() as u32;
        self.pins.nodes.push(PinNode {
            at: t.at,
            via,
            net: id,
            layer: t.layer,
            node,
            off_grid: !(top_on && bottom_on),
            bottom: pad(v.bottom),
            cut: pad(v.cut),
            top: pad(v.top),
        });
        if self.pins.bits.is_empty() {
            self.pins.bits = vec![0; self.n_nodes as usize / 64 + 1];
        }
        self.pins.bits[node as usize / 64] |= 1 << (node % 64);
        self.pins.index(k);
        self.marks.pin.push(PinMark::EMPTY);
        Some(k)
    }

    /// True when a pin node lies under grid node `node`.
    #[inline]
    pub fn has_pin(&self, node: u32) -> bool {
        self.pins
            .bits
            .get(node as usize / 64)
            .is_some_and(|w| w >> (node % 64) & 1 == 1)
    }

    /// The nodes of the search: the grid and the pin nodes.
    #[inline]
    pub fn total_nodes(&self) -> usize {
        self.n_nodes as usize + self.pins.nodes.len()
    }

    /// A pin node of net `id` at `at` under the grid node of layer `layer` there, for the tests of
    /// the search.
    #[cfg(test)]
    #[cfg(test)]
    pub(crate) fn push_test_pin(&mut self, kit: &Kit<'_>, id: u32, layer: u8, at: Point) -> u32 {
        let node = self.grid_node(kit, usize::from(layer), at).unwrap();
        let k = self.pins.nodes.len() as u32;
        self.pins.nodes.push(PinNode {
            at,
            via: 0,
            net: id,
            layer,
            node,
            off_grid: false,
            bottom: None,
            cut: None,
            top: None,
        });
        self.pins.index(k);
        if self.pins.bits.is_empty() {
            self.pins.bits = vec![0; self.n_nodes as usize / 64 + 1];
        }
        self.pins.bits[node as usize / 64] |= 1 << (node % 64);
        self.marks.pin.push(PinMark::EMPTY);
        k
    }

    /// Marks the pin nodes whose via pad on library layer `lib` meets `rect` of `owner`: `cut`
    /// is true for a rectangle of a cut layer. Owners that are fixed shapes leave no mark.
    pub fn mark_pins(&mut self, kit: &Kit<'_>, lib: u16, rect: Rect, owner: u32, cut: bool) {
        self.mark_pins_of(kit, lib, rect, None, owner, cut);
    }

    /// [`WindowGraph::mark_pins`] for metal of the mask `mask`.
    pub fn mark_pins_of(
        &mut self,
        kit: &Kit<'_>,
        lib: u16,
        rect: Rect,
        mask: Mask,
        owner: u32,
        cut: bool,
    ) {
        if self.pins.nodes.is_empty() || owner == EMPTY || is_fixed(owner) || is_block(owner) {
            return;
        }
        let halo = *self.pins.halo.get_or_insert_with(|| kit.tech.max_halo());
        let reach = kit.extent + halo;
        // The largest spacing a pad on this layer can ask of `rect`, so a pad beyond it in x or y
        // is no candidate before the exact spacing is computed.
        let bound = if cut {
            let l = usize::from(lib);
            kit.tech.cut_reach(l).max(kit.tech.layers[l].cut_pair_reach)
        } else {
            kit.tech.reach(usize::from(lib))
        };
        let across = self.pins.pad_reach.saturating_add(bound.max(0));
        let (x_lo, x_hi) = (rect.lo.x - reach, rect.hi.x + reach);
        let (y_lo, y_hi) = (rect.lo.y - across, rect.hi.y + across);
        let mut found: Vec<u32> = Vec::new();
        for bx in bin(x_lo)..=bin(x_hi) {
            for (_, ks) in self.pins.bins.range((bx, bin(y_lo))..=(bx, bin(y_hi))) {
                found.extend(ks.iter().copied().filter(|&k| {
                    let at = self.pins.nodes[k as usize].at;
                    x_lo <= at.x && at.x <= x_hi && y_lo <= at.y && at.y <= y_hi
                }));
            }
        }
        for k in found {
            let k = k as usize;
            let n = self.pins.nodes[k];
            let pads = [n.bottom, n.cut, n.top];
            // The cut pad on a cut layer with a `LAYER` spacing table with this one.
            if cut
                && let Some(c) = n.cut.filter(|c| c.lib != lib)
                && kit.tech.cut_layers_hit(
                    (c.lib.into(), c.rect),
                    (lib.into(), rect),
                    false,
                    false,
                    || false,
                    // As in the marks of a via site: the metal in the end is not known.
                    |_| [i64::MAX; 4],
                )
            {
                self.marks.put(slot(PIN_SPACE, k), owner);
            }
            for pad in pads.into_iter().flatten().filter(|p| p.lib == lib) {
                let is_cut = n.cut.is_some_and(|c| c.lib == lib && c.rect == pad.rect);
                if is_cut != cut {
                    continue;
                }
                let p = pad.rect;
                if rect.lo.x - bound >= p.hi.x
                    || p.lo.x >= rect.hi.x + bound
                    || rect.lo.y - bound >= p.hi.y
                    || p.lo.y >= rect.hi.y + bound
                {
                    continue;
                }
                let gaps = (!cut).then(|| {
                    let l = usize::from(lib);
                    let horizontal = kit.tech.layers[l].horizontal;
                    pad_gaps(kit.tech, l, horizontal, (pad.rect, pad.mask), (rect, mask))
                });
                let (sx, sy) = gaps.as_ref().map_or((bound, bound), PadGaps::most);
                let gap_x = (rect.lo.x - p.hi.x).max(p.lo.x - rect.hi.x);
                let gap_y = (rect.lo.y - p.hi.y).max(p.lo.y - rect.hi.y);
                let near =
                    gap_x < sx && gap_y < sy && gaps.as_ref().is_none_or(|g| g.holds(gap_x, gap_y));
                if !near {
                    continue;
                }
                self.marks.put(slot(PIN_SPACE, k), owner);
                if rect.lo.x <= p.hi.x
                    && p.lo.x <= rect.hi.x
                    && rect.lo.y <= p.hi.y
                    && p.lo.y <= rect.hi.y
                {
                    self.marks.put(slot(PIN_SHORT, k), owner);
                }
            }
        }
    }

    /// Marks the pads of the access via of pin node `k` as metal of `owner`: its metal and cut
    /// reach the other pin nodes and the grid.
    pub fn mark_pin_via(&mut self, kit: &Kit<'_>, k: u32, owner: u32) {
        let n = self.pins.nodes[k as usize];
        self.mark_pads(
            kit,
            [(n.bottom, false), (n.cut, true), (n.top, false)],
            owner,
        );
    }

    /// Marks the pads of the via `via` at `at` as metal of `owner` where the via leaves the range
    /// (its bottom layer is no layer of the range): the pin nodes and the grid see them.
    pub fn mark_access_via(
        &mut self,
        kit: &Kit<'_>,
        input: &DetailedInput,
        via: u32,
        at: Point,
        owner: u32,
    ) {
        let Some(v) = input.vias.get(via as usize) else {
            return;
        };
        let pad = |lib: u16| {
            via_pad(input, via, lib, at).map(|rect| PinPad {
                lib,
                rect,
                mask: input.masks.pad(lib, at),
            })
        };
        self.mark_pads(
            kit,
            [
                (pad(v.bottom), false),
                (pad(v.cut), true),
                (pad(v.top), false),
            ],
            owner,
        );
    }

    fn mark_pads(&mut self, kit: &Kit<'_>, pads: [(Option<PinPad>, bool); 3], owner: u32) {
        for (pad, cut) in pads {
            let Some(p) = pad else { continue };
            if let Some(l) = kit.layers.iter().position(|x| x.lib == p.lib) {
                self.mark_metal_of(kit, l, p.rect, p.mask, owner);
            } else if let Some(l) = kit.pairs.iter().position(|x| x.cut_lib == p.lib) {
                self.mark_cut(kit, l, p.rect, owner);
            } else {
                self.mark_pins_of(kit, p.lib, p.rect, p.mask, owner, cut);
                if cut {
                    self.mark_cut_across(kit, p.lib, p.rect, owner);
                }
            }
        }
    }
}

#[cfg(test)]
pub(super) mod tests;
