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
    /// The length of wire from a via centre that meets the minimum area with the pad, or 0.
    pub need: i32,
    /// The smallest track pitch along the wires (of the neighbouring layers).
    pub along_pitch: i32,
    /// The smallest track pitch of the layer itself (`getPitch` of the reference); 0 when the
    /// layer has fewer than two tracks.
    pub layer_pitch: i32,
    /// True when the layer has wrong-way steps: it is no `LEF58_RECTONLY` layer, it has no
    /// line-end rules in use, it has a neighbour layer and the factor is above 0.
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
    /// Mark the line-end and corner regions of shapes ([`end_regions`]).
    pub ends: bool,
    /// Price the vias at the ends of a short run inside a path ([`Grid::h`]).
    pub hops: bool,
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
    /// The first search state.
    pub base_state: u32,
    /// The states per node: [`Grid::kc`] per arrival class when the layer is `sided`, else
    /// [`Grid::kc`].
    pub k: u32,
    /// The states per arrival class: the minimum-area states, then the hop state when there is
    /// one.
    pub kc: u32,
    /// True when the layer has line-end rules: a state then also names how the path came to the
    /// node (the `CLS_*` classes), because the price of leaving a via pad depends on it and the
    /// search keeps one path per state. Sized by the layer, so a layer without end rules costs
    /// nothing, and a window with end rules holds [`CLASSES`] times the states.
    pub sided: bool,
    /// The minimum-area states per node.
    pub k_area: u32,
    /// The state of a short run after a via (a run under `reach`), or `NONE`: two paths that
    /// reach a node by such a run and by a longer one must not merge, because the vias at the
    /// two ends of the short run may leave metal of the net under the spacing. The state after
    /// it, `h + 1`, is the end of a via: a path that came by a run and a path that came by a via
    /// leave the node with different prices.
    pub h: u32,
    /// The run after a via, in DBU, under which the pads at its two ends may be under the
    /// spacing: the longest pad along the wires of the layer and the largest spacing around.
    pub reach: i32,
    /// The length of wire one state stands for.
    pub q: i32,
    /// The length of wire the rule needs from a via centre.
    pub need: i32,
    /// Division by [`Grid::k`], for decoding a state.
    pub div_k: Div,
    /// Division by the number of coordinates, for decoding a node.
    pub div_nc: Div,
}

/// How a path came to a node of a `sided` layer, the class part of a state.
pub(super) const CLS_START: u32 = 0;
/// By a via from the layer below (the pad on this layer is the top pad of that via).
pub(super) const CLS_UP: u32 = 1;
/// By a via from the layer above (the pad on this layer is the bottom pad of that via).
pub(super) const CLS_DOWN: u32 = 2;
/// Along the line, from the low coordinate.
pub(super) const CLS_LO: u32 = 3;
/// Along the line, from the high coordinate.
pub(super) const CLS_HI: u32 = 4;
/// The classes of a `sided` layer.
pub(super) const CLASSES: u32 = 5;

/// True when layer `lib` has a rule the end marks come from.
pub(super) fn has_end_rules(tech: &Tech, lib: usize) -> bool {
    !tech.eol(lib).is_empty()
        || !tech.lef58_eol(lib).is_empty()
        || !tech.eol_keepout(lib).is_empty()
        || !tech.corner_spacing(lib).is_empty()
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

/// Which mark of a pad a region sets ([`WindowGraph::mark_overlap`]).
#[derive(Clone, Copy, PartialEq, Eq)]
enum Mark {
    Space,
    SpaceBelow,
    /// The end mark of `END_*` kind on the low or high side.
    End(usize, bool),
}

/// The conflict marks of one window.
#[derive(Clone, Debug, Default)]
pub(super) struct Marks {
    pub wire_short: Vec<u32>,
    pub wire_space: Vec<u32>,
    pub via_short: Vec<u32>,
    pub via_space: Vec<u32>,
    /// Sites whose pad would sit closer than the same-net spacing, without touching it, to metal
    /// of the owner. Priced to that owner only (and to several, which cannot be told apart).
    pub via_gap: Vec<u32>,
    /// Sites whose cut would break a cut spacing table (`LEF58_SPACINGTABLE`) with a cut of the
    /// owner, apart from it: two cuts of one net, from different runs or pieces.
    /// Priced to that owner only; empty when no cut layer has a table.
    pub via_cut: Vec<u32>,
    /// Per node, with line ends on, six marks (`node * 6 + kind * 2 + side`, see [`Marks::end_at`]):
    /// another owner's metal lies in an end region of a pad or a wire end at the node, on its
    /// low or high coordinate side along the wires. Priced when the metal ends on that side
    /// ([`Kit::ends`]); empty without ends. 24 bytes per node.
    pub end: Vec<u32>,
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
pub(super) const VIA_GAP: u32 = 4;
pub(super) const VIA_CUT: u32 = 5;
pub(super) const END: u32 = 6;
pub(super) const PIN_SHORT: u32 = 7;
pub(super) const PIN_SPACE: u32 = 8;
pub(super) const PIN_GAP: u32 = 9;
/// The first array of the wrong-way marks; three per layer ([`ww_kind`]).
const WW_FIRST: u32 = 16;
pub(super) const WW_SHORT: u32 = 0;
pub(super) const WW_SPACE: u32 = 1;
pub(super) const WW_GAP: u32 = 2;

/// The array of the wrong-way marks `which` (`WW_*`) of layer `l`.
#[inline]
pub(super) fn ww_kind(l: usize, which: u32) -> u32 {
    WW_FIRST + 3 * l as u32 + which
}

/// A slot of the marks: one entry of one array, as the array and the index in it.
#[inline]
pub(super) fn slot(kind: u32, idx: usize) -> u64 {
    (u64::from(kind) << 32) | idx as u64
}

/// The marks of the wrong-way sites of one layer: the metal of the step (the width, from the
/// lower line to the upper) meets the shape (`short`), is closer than the spacing (`space`), or
/// is apart from a shape of the same owner under the spacing of one owner (`gap`). 12 bytes per
/// site.
#[derive(Clone, Debug, Default)]
pub(super) struct WwMarks {
    pub short: Vec<u32>,
    pub space: Vec<u32>,
    pub gap: Vec<u32>,
}

/// The shapes whose ends are marked: the pad of the via above (bottom pad), the pad of the via
/// below (top pad) and the end of a wire.
pub(super) const END_UP: usize = 0;
pub(super) const END_DOWN: usize = 1;
pub(super) const END_WIRE: usize = 2;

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
            VIA_GAP => self.via_gap[i],
            VIA_CUT => self.via_cut[i],
            END => self.end[i],
            PIN_SHORT => self.pin[i].short,
            PIN_SPACE => self.pin[i].space,
            PIN_GAP => self.pin[i].gap,
            k => {
                let m = &self.ww[((k - WW_FIRST) / 3) as usize];
                match (k - WW_FIRST) % 3 {
                    WW_SHORT => m.short[i],
                    WW_SPACE => m.space[i],
                    _ => m.gap[i],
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
            VIA_GAP => &mut self.via_gap[i],
            VIA_CUT => &mut self.via_cut[i],
            END => &mut self.end[i],
            PIN_SHORT => &mut self.pin[i].short,
            PIN_SPACE => &mut self.pin[i].space,
            PIN_GAP => &mut self.pin[i].gap,
            k => {
                let m = &mut self.ww[((k - WW_FIRST) / 3) as usize];
                match (k - WW_FIRST) % 3 {
                    WW_SHORT => &mut m.short[i],
                    WW_SPACE => &mut m.space[i],
                    _ => &mut m.gap[i],
                }
            }
        }
    }

    /// True when every entry of every array equals the one of `o`, for the tests.
    #[cfg(test)]
    pub fn same_cells(&self, o: &Marks) -> bool {
        let pins = |m: &Marks| -> Vec<(u32, u32, u32)> {
            m.pin.iter().map(|p| (p.short, p.space, p.gap)).collect()
        };
        let ww = |m: &Marks| -> Vec<(Vec<u32>, Vec<u32>, Vec<u32>)> {
            m.ww.iter()
                .map(|w| (w.short.clone(), w.space.clone(), w.gap.clone()))
                .collect()
        };
        self.wire_short == o.wire_short
            && self.wire_space == o.wire_space
            && self.via_short == o.via_short
            && self.via_space == o.via_space
            && self.via_gap == o.via_gap
            && self.via_cut == o.via_cut
            && self.end == o.end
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
            &self.via_gap,
            &self.via_cut,
            &self.end,
        ]
        .iter()
        .map(|x| x.capacity() * 4)
        .sum::<usize>();
        let w = self
            .ww
            .iter()
            .map(|m| (m.short.capacity() + m.space.capacity() + m.gap.capacity()) * 4)
            .sum::<usize>();
        (v + w + self.pin.capacity() * 12) as u64
    }

    /// The cut table mark at `node`: empty without a table.
    #[inline]
    pub fn cut_at(&self, node: usize) -> u32 {
        self.via_cut.get(node).copied().unwrap_or(EMPTY)
    }

    /// The mark of `kind` (`END_*`) at `node` on the high (`hi`) or the low side along the wires.
    #[inline]
    pub fn end_at(&self, node: usize, kind: usize, hi: bool) -> u32 {
        self.end[node * 6 + kind * 2 + usize::from(hi)]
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
    /// The search states of all grids.
    pub n_states: u32,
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
            grids.push(Grid {
                lines,
                off_track,
                usable,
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
            g.k_area = g.k;
            g.h = NONE;
            g.div_nc = Div::new(g.coords.len().max(1) as u32);
            let ext = |r: Rect| {
                (if info.horizontal {
                    r.width()
                } else {
                    r.height()
                }) as i32
            };
            let mut reach = 0i32;
            for p in [l.checked_sub(1), Some(l)]
                .into_iter()
                .flatten()
                .filter_map(|q| kit.pairs.get(q))
            {
                reach = reach.max(ext(p.bottom)).max(ext(p.top));
            }
            let spacing = (l.saturating_sub(1)..(l + 2).min(n))
                .map(|q| kit.tech.max_spacing(usize::from(kit.layers[q].lib)))
                .max()
                .unwrap_or(0);
            // Two cuts of one run on a cut layer with a table: the cut size and the largest
            // spacing of its tables, so the search reads far enough to price the pair.
            let mut cut_reach = 0i32;
            for p in [l.checked_sub(1), Some(l)]
                .into_iter()
                .flatten()
                .filter_map(|q| kit.pairs.get(q))
            {
                let r = kit.tech.cut_table_reach(usize::from(p.cut_lib));
                if r > 0 {
                    cut_reach = cut_reach.max(ext(p.cut) + r);
                }
            }
            if kit.hops && ((spacing > 0 && reach > 0) || cut_reach > 0) {
                g.reach = (reach + spacing).max(cut_reach);
                g.h = g.k;
                g.k += 2;
            }
            g.kc = g.k;
            g.sided = kit.ends && has_end_rules(kit.tech, usize::from(info.lib));
            if g.sided {
                g.k *= CLASSES;
            }
            g.div_k = Div::new(g.k);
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
            no_via: vec![0; nodes / 64 + 1],
            n_nodes: base as u32,
            n_states: state as u32,
            owned: Vec::new(),
            size,
            too_large: false,
            pins: super::pins::PinTable::default(),
            marks: Marks {
                wire_short: vec![EMPTY; nodes],
                wire_space: vec![EMPTY; nodes],
                via_short: vec![EMPTY; nodes],
                via_space: vec![EMPTY; nodes],
                via_gap: vec![EMPTY; nodes],
                via_cut: if kit
                    .pairs
                    .iter()
                    .any(|p| kit.tech.cut_table_reach(usize::from(p.cut_lib)) > 0)
                {
                    vec![EMPTY; nodes]
                } else {
                    Vec::new()
                },
                end: if kit.ends {
                    vec![EMPTY; nodes * 6]
                } else {
                    Vec::new()
                },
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
                gap: vec![EMPTY; sites],
            };
        }
    }

    /// Marks what metal `rect` on layer `l` of `owner` does to wires and vias around it.
    #[allow(clippy::too_many_lines, reason = "wire steps, then the two via pads")]
    pub fn mark_metal(&mut self, kit: &Kit<'_>, l: usize, rect: Rect, owner: u32) {
        let info = &kit.layers[l];
        self.mark_pins(kit, info.lib, rect, owner, false);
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
                        self.marks.put(slot(WIRE_SPACE, row + c), owner);
                        if short && q + hw >= bl && p - hw <= bh {
                            self.marks.put(slot(WIRE_SHORT, row + c), owner);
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
            mark_gap_sites(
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
            mark_gap_sites(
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
        if kit.ends {
            self.mark_ends(kit, l, rect, owner);
        }
        self.mark_ww(kit, l, rect, owner);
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
    /// ends at no run, the pessimism of `TritonRoute` (IEEE TCAD 2021, section V-A). A step
    /// ends at wires on its lines, so its own ends are no line ends ([`Kit::ends`] marks none).
    fn mark_ww(&mut self, kit: &Kit<'_>, l: usize, rect: Rect, owner: u32) {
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
        let reach = kit.tech.max_spacing(lib);
        let mut sites: Vec<(usize, usize, usize)> = Vec::new();
        self.ww_sites_near(kit, l, (al, ah, bl, bh), reach, |i, k, s| {
            sites.push((i, k, s));
        });
        let to_rect = |a0: i32, a1: i32, b0: i32, b1: i32| {
            if horizontal {
                Rect {
                    lo: Point { x: b0, y: a0 },
                    hi: Point { x: b1, y: a1 },
                }
            } else {
                Rect {
                    lo: Point { x: a0, y: b0 },
                    hi: Point { x: a1, y: b1 },
                }
            }
        };
        let end = kit.tech.spacing(lib, w, rmin, 0, true) as i32;
        for (i, k, site) in sites {
            let c = self.grids[l].ww[k] as usize;
            let (a0, a1, b0, b1) = self.ww_box(kit, l, i, c);
            let side = kit.tech.spacing(lib, w, rmin, i64::from(a1 - a0), true) as i32;
            let (gap_a, gap_b) = ((al - a1).max(a0 - ah), (bl - b1).max(b0 - bh));
            if gap_a < end && gap_b < side {
                self.marks.put(slot(ww_kind(l, WW_SPACE), site), owner);
                if gap_a <= 0 && gap_b <= 0 {
                    self.marks.put(slot(ww_kind(l, WW_SHORT), site), owner);
                }
            }
            if gap_violates(kit.tech, lib, to_rect(a0, a1, b0, b1), rect) {
                self.marks.put(slot(ww_kind(l, WW_GAP), site), owner);
            }
        }
    }

    /// Marks the places where a wire or via pad would break a line-end or corner rule with the
    /// metal `rect` of `owner` on layer `l`: wire steps and pads in the regions beyond the ends
    /// and corners of `rect` ([`end_regions`]), and pads whose own end regions reach `rect`.
    /// The marks are spacing marks; a maximal rectangle stands for the shape, so an end inside a
    /// polygon is marked too.
    fn mark_ends(&mut self, kit: &Kit<'_>, l: usize, rect: Rect, owner: u32) {
        let info = &kit.layers[l];
        let lib = usize::from(info.lib);
        let hw = info.width / 2;
        let mut bodies: Vec<Rect> = Vec::new();
        end_regions(kit.tech, lib, rect, true, &mut bodies);
        // The pads of the via above (sites on this layer) and below (sites on the layer below),
        // and the end of a wire of the layer: a square of the wire width, which is the end of a
        // wire grown to the node. The end regions of a pad assume it is as wide across the
        // tracks as the wire, as the pads of the kit are: the corner squares of a wider pad
        // reach further across and are not marked.
        let (cap_lo, cap_hi) = (-hw, info.width - hw);
        let cap = Rect {
            lo: Point {
                x: cap_lo,
                y: cap_lo,
            },
            hi: Point {
                x: cap_hi,
                y: cap_hi,
            },
        };
        let pads: [Option<(Rect, usize, bool)>; 3] = [
            kit.pairs.get(l).map(|p| (p.bottom, END_UP, false)),
            (l > 0).then(|| (kit.pairs[l - 1].top, END_DOWN, true)),
            Some((cap, END_WIRE, false)),
        ];
        let mut sided: Vec<(Rect, Side)> = Vec::new();
        for q in &bodies {
            let g = &self.grids[l];
            let nc = g.coords.len();
            let (a0, a1, b0, b1) = if info.horizontal {
                (q.lo.y, q.hi.y, q.lo.x, q.hi.x)
            } else {
                (q.lo.x, q.hi.x, q.lo.y, q.hi.y)
            };
            if nc >= 2 {
                let i0 = g.lines.partition_point(|&t| t + hw <= a0);
                let i1 = g.lines.partition_point(|&t| t - hw < a1);
                let c0 = g
                    .coords
                    .partition_point(|&v| v + hw <= b0)
                    .saturating_sub(1);
                let c1 = g.coords.partition_point(|&v| v - hw < b1).min(nc - 1);
                for i in i0..i1 {
                    let row = g.base as usize + i * nc;
                    for c in c0..c1 {
                        if g.coords[c + 1] + hw > b0 && g.coords[c] - hw < b1 {
                            self.marks.put(slot(WIRE_SPACE, row + c), owner);
                        }
                    }
                }
            }
        }
        for (pad, kind, below) in pads.iter().flatten() {
            // The regions around `rect` that this pad may not sit in (the pad is the other metal).
            if *kind != END_WIRE {
                sided.clear();
                end_regions_sided(
                    kit.tech,
                    lib,
                    rect,
                    info.horizontal,
                    false,
                    Some(*pad),
                    &mut sided,
                );
                for (q, _) in &sided {
                    let which = if *below {
                        Mark::SpaceBelow
                    } else {
                        Mark::Space
                    };
                    self.mark_overlap(l, info.horizontal, *pad, *q, owner, which);
                }
            }
            // The regions around the pad that `rect` may not be in: the pad ends the metal on one
            // side along the wires in a path (the search prices the side, [`Marks::end`]); the
            // sides across stay spacing marks.
            sided.clear();
            end_regions_sided(
                kit.tech,
                lib,
                *pad,
                info.horizontal,
                false,
                Some(rect),
                &mut sided,
            );
            for (q, side) in &sided {
                let which = match side {
                    Side::Lo => Mark::End(*kind, false),
                    Side::Hi => Mark::End(*kind, true),
                    Side::Across if *kind == END_WIRE => continue,
                    Side::Across if *below => Mark::SpaceBelow,
                    Side::Across => Mark::Space,
                };
                self.mark_overlap(l, info.horizontal, *q, rect, owner, which);
            }
        }
    }

    /// Marks the nodes where `rel`, moved to the node, overlaps `target` with area: the via
    /// sites on layer `l` (`Mark::Space`) or on the layer below at the nodes of layer `l`
    /// (`Mark::SpaceBelow`) as spacing, or the nodes of layer `l` on one side of a pad.
    fn mark_overlap(
        &mut self,
        l: usize,
        horizontal: bool,
        rel: Rect,
        target: Rect,
        owner: u32,
        which: Mark,
    ) {
        let g = &self.grids[l];
        let (x0, x1) = (target.lo.x - rel.hi.x, target.hi.x - rel.lo.x);
        let (y0, y1) = (target.lo.y - rel.hi.y, target.hi.y - rel.lo.y);
        let (a0, a1, b0, b1) = if horizontal {
            (y0, y1, x0, x1)
        } else {
            (x0, x1, y0, y1)
        };
        let i0 = g.lines.partition_point(|&t| t <= a0);
        let i1 = g.lines.partition_point(|&t| t < a1);
        let c0 = g.coords.partition_point(|&v| v <= b0);
        let c1 = g.coords.partition_point(|&v| v < b1);
        for i in i0..i1 {
            for c in c0..c1 {
                let site = if which == Mark::SpaceBelow {
                    let (dl, dc) = (g.dn_line[c], g.dn_coord[i]);
                    if dl == NONE || dc == NONE {
                        continue;
                    }
                    self.grids[l - 1].node(dl, dc) as usize
                } else {
                    g.base as usize + i * g.coords.len() + c
                };
                let s = match which {
                    Mark::Space | Mark::SpaceBelow => slot(VIA_SPACE, site),
                    Mark::End(kind, hi) => slot(END, site * 6 + kind * 2 + usize::from(hi)),
                };
                self.marks.put(s, owner);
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
        let table = kit.tech.cut_table_reach(lib) > 0;
        for i in i0..i1 {
            let row = g.base as usize + i * nc;
            for c in c0..c1 {
                self.marks.put(slot(VIA_SPACE, row + c), owner);
                let (t, v) = (g.lines[i], g.coords[c]);
                if t >= sa0 && t <= sa1 && v >= sb0 && v <= sb1 {
                    self.marks.put(slot(VIA_SHORT, row + c), owner);
                }
                if table {
                    // Two cuts of one net apart that break the table: the price of a forbidden
                    // via to via length, whichever runs or pieces the cuts belong to.
                    let at = Point {
                        x: if info.horizontal { v } else { t },
                        y: if info.horizontal { t } else { v },
                    };
                    let cut = Rect {
                        lo: Point {
                            x: p.cut.lo.x + at.x,
                            y: p.cut.lo.y + at.y,
                        },
                        hi: Point {
                            x: p.cut.hi.x + at.x,
                            y: p.cut.hi.y + at.y,
                        },
                    };
                    if kit.tech.cut_pair_violates(lib, cut, rect) {
                        self.marks.put(slot(VIA_CUT, row + c), owner);
                    }
                }
            }
        }
    }
}

/// The regions of layer `lib` beyond the ends and corners of `rect` where metal of another owner
/// breaks an end-of-line rule (classic and `LEF58_SPACING`: `space` ahead, `within` beside),
/// an end-of-line keep-out (`backward`, `side`, `forward`) or a convex corner spacing (a square
/// of the spacing of the row of the width of `rect` at each corner). An edge is an end when it
/// is shorter than the rule's end-of-line width.
pub(super) fn end_regions(tech: &Tech, lib: usize, rect: Rect, bodies: bool, out: &mut Vec<Rect>) {
    let mut sided = Vec::new();
    end_regions_sided(tech, lib, rect, true, bodies, None, &mut sided);
    out.extend(sided.into_iter().map(|x| x.0));
}

/// The side of a metal shape an end region is on, along the wires of its layer: the low
/// coordinate, the high one, or across the wires (a region of a short edge beside the wires).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Side {
    Lo,
    Hi,
    Across,
}

/// An end rule: the edge length under which an edge is an end, the (ahead, beside) of the two
/// directions and the backward reach.
type EndRule = (i64, [(i32, i32); 2], i32);

/// [`end_regions`] with the side of each region, for a layer whose wires run `horizontal`.
/// `facing` is the shape the region is for, when known: the spacing between two line ends
/// (`ENDTOEND`) applies when its edge facing `rect` is an end too (shorter than the rule's end
/// width), the rule's own spacing and `WITHIN` when it is not.
pub(super) fn end_regions_sided(
    tech: &Tech,
    lib: usize,
    rect: Rect,
    horizontal: bool,
    bodies: bool,
    facing: Option<Rect>,
    out: &mut Vec<(Rect, Side)>,
) {
    let r = |x0: i32, y0: i32, x1: i32, y1: i32| Rect {
        lo: Point { x: x0, y: y0 },
        hi: Point { x: x1, y: y1 },
    };
    let (w, h) = (rect.width(), rect.height());
    // (edge length, ahead, behind, beside) per end rule, per direction: along the wires (the
    // left and right ends of a horizontal layer) and across them.
    let mut ends: Vec<EndRule> = Vec::new();
    for e in tech.eol(lib).iter().chain(tech.lef58_eol(lib)) {
        // A pad or a wire end (not the body of a wire passing) faces an end at the `ENDTOEND`
        // spacing, and the parallel-edge spacing (`ENDPRLSPACING`) is the box of every edge.
        let mut space = e.space;
        if let Some((s, _)) = e.end_prl {
            space = space.max(s);
        }
        let mut dirs = [(space, e.within); 2];
        if !bodies && let Some(t) = e.end_to_end {
            for (k, d) in dirs.iter_mut().enumerate() {
                // The length of the facing edge of the other shape: its extent across the
                // direction of the region.
                let facing_len = facing.map(|f| {
                    let (fw, fh) = (f.width(), f.height());
                    if k == 0 { fh } else { fw }
                });
                if facing_len.is_none_or(|n| n < i64::from(e.width)) {
                    d.0 = d.0.max(t.space);
                    d.1 = d.1.max(t.extension.map_or(0, |x| x * 2));
                }
            }
        }
        ends.push((
            i64::from(e.width),
            [(dirs[0].0, dirs[0].1), (dirs[1].0, dirs[1].1)],
            0,
        ));
    }
    for k in tech.eol_keepout(lib) {
        if bodies && k.corner_only {
            continue;
        }
        let d = (k.forward, k.side);
        ends.push((i64::from(k.eol_width), [d, d], k.backward));
    }
    // Along the wires the low and high ends are the sides; the rest lie across them.
    let (left, right, bottom, top) = if horizontal {
        (Side::Lo, Side::Hi, Side::Across, Side::Across)
    } else {
        (Side::Across, Side::Across, Side::Lo, Side::Hi)
    };
    for (edge, [(ax, bx), (ay, by)], behind) in ends {
        let (lo, hi) = (rect.lo, rect.hi);
        // Ends at the left and right: edges of length `h`.
        if h < edge {
            let (ahead, beside) = (ax, bx);
            out.push((
                r(hi.x - behind, lo.y - beside, hi.x + ahead, hi.y + beside),
                right,
            ));
            out.push((
                r(lo.x - ahead, lo.y - beside, lo.x + behind, hi.y + beside),
                left,
            ));
        }
        // Ends at the bottom and top: edges of length `w`.
        if w < edge {
            let (ahead, beside) = (ay, by);
            out.push((
                r(lo.x - beside, hi.y - behind, hi.x + beside, hi.y + ahead),
                top,
            ));
            out.push((
                r(lo.x - beside, lo.y - ahead, hi.x + beside, lo.y + behind),
                bottom,
            ));
        }
    }
    let width = w.min(h);
    for c in tech.corner_spacing(lib).iter().filter(|_| !bodies) {
        if !matches!(c.corner, sc_db::library::CornerKind::Convex { .. }) {
            continue;
        }
        let Some(row) = c.rows.iter().rev().find(|x| i64::from(x.width) <= width) else {
            continue;
        };
        let s = row.spacing;
        let (lo, hi) = (rect.lo, rect.hi);
        let side = |x_hi: bool, y_hi: bool| {
            if horizontal {
                if x_hi { Side::Hi } else { Side::Lo }
            } else if y_hi {
                Side::Hi
            } else {
                Side::Lo
            }
        };
        out.push((r(hi.x, hi.y, hi.x + s, hi.y + s), side(true, true)));
        out.push((r(lo.x - s, hi.y, lo.x, hi.y + s), side(false, true)));
        out.push((r(lo.x - s, lo.y - s, lo.x, lo.y), side(false, false)));
        out.push((r(hi.x, lo.y - s, hi.x + s, lo.y), side(true, false)));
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
            marks.put(slot(VIA_SPACE, site), owner);
            if x >= sx0 && x <= sx1 && y >= sy0 && y <= sy1 {
                marks.put(slot(VIA_SHORT, site), owner);
            }
        }
    }
}

/// How two shapes of one net on a layer face each other: the squared distance between them and
/// the parallel run length (0 at a corner), or `None` when they overlap or abut and are one
/// shape.
pub(super) fn facing(a: Rect, b: Rect) -> Option<(i64, i64)> {
    let ox = i64::from(a.hi.x.min(b.hi.x) - a.lo.x.max(b.lo.x));
    let oy = i64::from(a.hi.y.min(b.hi.y) - a.lo.y.max(b.lo.y));
    if ox >= 0 && oy >= 0 {
        None
    } else if ox >= 0 {
        Some((oy * oy, ox))
    } else if oy >= 0 {
        Some((ox * ox, oy))
    } else {
        Some((ox * ox + oy * oy, 0))
    }
}

/// The box between `a` and `b` where they face each other across a gap, or `None` at a corner or
/// when they touch.
pub(super) fn gap_strip(a: Rect, b: Rect) -> Option<Rect> {
    let (ox, oy) = (
        a.hi.x.min(b.hi.x) - a.lo.x.max(b.lo.x),
        a.hi.y.min(b.hi.y) - a.lo.y.max(b.lo.y),
    );
    let r = |x0: i32, y0: i32, x1: i32, y1: i32| Rect {
        lo: Point { x: x0, y: y0 },
        hi: Point { x: x1, y: y1 },
    };
    if ox > 0 && oy < 0 {
        Some(r(
            a.lo.x.max(b.lo.x),
            a.hi.y.min(b.hi.y),
            a.hi.x.min(b.hi.x),
            a.lo.y.max(b.lo.y),
        ))
    } else if oy > 0 && ox < 0 {
        Some(r(
            a.hi.x.min(b.hi.x),
            a.lo.y.max(b.lo.y),
            a.lo.x.max(b.lo.x),
            a.hi.y.min(b.hi.y),
        ))
    } else {
        None
    }
}

/// True when shapes `a` and `b` of one net on layer `lib` are apart and closer than the spacing
/// the layer asks of one owner at their widths and parallel run length.
pub(super) fn gap_violates(tech: &Tech, lib: usize, a: Rect, b: Rect) -> bool {
    let Some((d2, prl)) = facing(a, b) else {
        return false;
    };
    let wa = a.width().min(a.height());
    let wb = b.width().min(b.height());
    let need = tech.spacing(lib, wa, wb, prl, false);
    d2 < need * need
}

/// Marks as gap the via sites whose pad `pad` (about the site) faces `rect` of `owner` across a
/// gap under the same-owner spacing of the layer: metal of one net that is closer than the
/// spacing and does not touch is a spacing violation of its own polygon, so the search prices it
/// as it prices another owner's metal. A pad that overlaps or abuts `rect` is one shape with it
/// and is legal. The price is the conflict cost of Dr. CU (G. Chen et al., IEEE TCAD 2020,
/// section IV-A) applied to the net's own shapes, which its spacing rule skips and the checks
/// count.
#[allow(
    clippy::too_many_arguments,
    reason = "one rule over a layer and its neighbour"
)]
fn mark_gap_sites(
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
    let reach = tech.max_spacing(lib);
    if reach <= 0 {
        return;
    }
    let (x0, x1) = (rect.lo.x - reach - pad.hi.x, rect.hi.x + reach - pad.lo.x);
    let (y0, y1) = (rect.lo.y - reach - pad.hi.y, rect.hi.y + reach - pad.lo.y);
    let (a0, a1, b0, b1) = if horizontal {
        (y0, y1, x0, x1)
    } else {
        (x0, x1, y0, y1)
    };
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
            let at = Rect {
                lo: Point {
                    x: x + pad.lo.x,
                    y: y + pad.lo.y,
                },
                hi: Point {
                    x: x + pad.hi.x,
                    y: y + pad.hi.y,
                },
            };
            if !gap_violates(tech, lib, at, rect) {
                continue;
            }
            let site = match below {
                None => Some(g.base as usize + i * nc + c),
                Some(d) => {
                    let (dl, dc) = (g.dn_line[c], g.dn_coord[i]);
                    (dl != NONE && dc != NONE).then(|| d.node(dl, dc) as usize)
                }
            };
            let Some(site) = site else { continue };
            marks.put(slot(VIA_GAP, site), owner);
        }
    }
}

#[cfg(test)]
mod tests {
    use sc_core::geom::{Point, Rect};
    use sc_db::library::{Direction, Layer, LayerKind, LayerRules, Spacing, SpacingRule};
    use sc_drc::Tech;

    use super::{
        Div, EMPTY, END_UP, FIXED, HELD, Kit, LayerInfo, LayerUse, MANY, PairVia, Side,
        WindowGraph, add, end_regions, end_regions_sided,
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

    /// `m1` horizontal and `m2` vertical, width 100, with an end-of-line rule on `m1`: space
    /// 300 ahead of an edge shorter than 150, 50 beside.
    fn tech() -> Tech {
        let (layers, mut rules) = tech_layers();
        rules[0].spacing.push(Spacing {
            min: 300,
            rule: SpacingRule::EndOfLine {
                width: 150,
                within: 50,
                parallel: None,
            },
        });
        Tech::new(&layers, &rules, 1000, 1).0
    }

    /// The layers of the tests and their empty rules.
    fn tech_layers() -> (Vec<Layer>, Vec<LayerRules>) {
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
        ];
        (layers, vec![LayerRules::default(); 3])
    }

    #[test]
    fn an_end_of_line_region_lies_ahead_of_a_short_edge_only() {
        let t = tech();
        let mut out = Vec::new();
        // A horizontal wire of width 100 from x = 100 to 700: its left and right edges are ends.
        end_regions(&t, 0, rect(100, 450, 700, 550), false, &mut out);
        assert_eq!(out, [rect(700, 400, 1000, 600), rect(-200, 400, 100, 600)]);
        // A wide shape has no end.
        out.clear();
        end_regions(&t, 0, rect(100, 300, 700, 700), false, &mut out);
        assert_eq!(out, []);
    }

    #[test]
    fn a_step_ahead_of_another_owners_line_end_is_marked_only_with_ends() {
        let t = tech();
        let tracks: Vec<i32> = (0..10).map(|k| 100 + 200 * k).collect();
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
        let xs: Vec<i32> = vec![0, 2000];
        let pad = rect(-50, -50, 50, 50);
        let marked = |ends: bool| {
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
                ends,
                hops: true,
                extent: 0,
            };
            let uses: Vec<LayerUse> = (0..2)
                .map(|_| LayerUse {
                    forced: Vec::new(),
                    coords: Vec::new(),
                })
                .collect();
            let mut g = WindowGraph::build(&kit, rect(0, 0, 2000, 2000), (0, 0), (1, 1), &uses);
            // Another owner's line end on track y = 500 at x = 700; the step 900..1100 on the
            // track y = 700 is beside the region, the step 700..900 on y = 500 is in it.
            g.mark_metal(&kit, 0, rect(100, 450, 700, 550), 5);
            let gr = &g.grids[0];
            let step = |y: i32, x: i32| {
                let i = gr.lines.binary_search(&y).unwrap() as u32;
                let c = gr.coords.binary_search(&x).unwrap() as u32;
                g.marks.wire_space[gr.node(i, c) as usize]
            };
            // The site of a via at (900, 500): its pad (850..950) lies in the region.
            let i = gr.lines.binary_search(&500).unwrap() as u32;
            let c = gr.coords.binary_search(&900).unwrap() as u32;
            let site = g.marks.via_space[gr.node(i, c) as usize];
            (step(500, 900), step(700, 900), site)
        };
        assert_eq!(marked(true), (5, EMPTY, 5));
        assert_eq!(marked(false).0, EMPTY);
        assert_eq!(marked(false).2, EMPTY);
    }

    #[test]
    fn a_via_site_facing_a_pad_of_its_own_net_across_a_gap_under_the_spacing_is_marked() {
        // Plain spacing 100 on `m1` and `m2`; pads 140 wide on tracks 200 apart.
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
        ];
        let mut rules = vec![LayerRules::default(); 3];
        for r in [0, 2] {
            rules[r].spacing.push(Spacing {
                min: 100,
                rule: SpacingRule::Plain,
            });
        }
        let t = Tech::new(&layers, &rules, 1000, 1).0;
        let tracks: Vec<i32> = (0..10).map(|k| 100 + 200 * k).collect();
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
        let xs: Vec<i32> = vec![0, 2000];
        let pad = rect(-70, -70, 70, 70);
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
            ends: false,
            hops: false,
            extent: 0,
        };
        let uses: Vec<LayerUse> = (0..2)
            .map(|_| LayerUse {
                forced: Vec::new(),
                coords: Vec::new(),
            })
            .collect();
        let mut g = WindowGraph::build(&kit, rect(0, 0, 2000, 2000), (0, 0), (1, 1), &uses);
        // The pad of a via of net 5 at (700, 500).
        g.mark_metal(&kit, 0, rect(630, 430, 770, 570), 5);
        let gr = &g.grids[0];
        let gap = |x: i32, y: i32| {
            let i = gr.lines.binary_search(&y).unwrap() as u32;
            let c = gr.coords.binary_search(&x).unwrap() as u32;
            g.marks.via_gap[gr.node(i, c) as usize]
        };
        // One track up: a gap of 60. Two tracks up: 260. On top of it: one shape.
        assert_eq!(gap(700, 700), 5);
        assert_eq!(gap(700, 900), EMPTY);
        assert_eq!(gap(700, 500), EMPTY);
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
        let (layers, mut rules) = tech_layers();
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
            need: 0,
            along_pitch: 200,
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
            ends: false,
            hops: false,
            extent: 0,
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
            need: 0,
            along_pitch: 200,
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
            ends: false,
            hops: false,
            extent: 0,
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

    #[test]
    fn a_wrong_way_step_beside_metal_of_its_own_net_under_the_spacing_is_a_gap() {
        // The same-owner spacing is 100 too: metal 60 from the step and apart from it is a gap,
        // metal that touches it is one shape, metal 100 away is clear.
        with_wrong_way(&[], |kit, mut g| {
            g.mark_metal(kit, 0, rect(810, 560, 900, 640), 5);
            assert_eq!(ww_mark(&g, |m| &m.gap, 500, 700), 5);
        });
        with_wrong_way(&[], |kit, mut g| {
            g.mark_metal(kit, 0, rect(750, 560, 900, 640), 5);
            assert_eq!(ww_mark(&g, |m| &m.gap, 500, 700), super::EMPTY);
        });
        with_wrong_way(&[], |kit, mut g| {
            g.mark_metal(kit, 0, rect(850, 560, 900, 640), 5);
            assert_eq!(ww_mark(&g, |m| &m.gap, 500, 700), super::EMPTY);
        });
    }

    /// `m1` horizontal and `m2` vertical, width 100, with a `LEF58` end-of-line rule on `m1`:
    /// 100 ahead of an edge under 150, 50 beside, 300 between two ends.
    fn tech_end_to_end() -> Tech {
        let (layers, mut rules) = tech_layers();
        rules[0].eol_spacing.push(sc_db::library::EolSpacing {
            space: 100,
            eol_width: 150,
            exact_width: false,
            wrong_dir_space: None,
            opposite_width: None,
            within: 50,
            wrong_dir_within: None,
            same_mask: false,
            end_prl: None,
            end_to_end: Some(sc_db::library::EolEndToEnd {
                space: 300,
                cut_space: None,
                extension: None,
                other_end_width: None,
            }),
            length: None,
            parallel_edge: None,
            enclose_cut: None,
        });
        Tech::new(&layers, &rules, 1000, 1).0
    }

    #[test]
    fn the_end_regions_of_a_pad_carry_their_side_and_the_end_to_end_spacing() {
        let t = tech_end_to_end();
        let pad = rect(-50, -50, 50, 50);
        let mut out = Vec::new();
        end_regions_sided(&t, 0, pad, true, false, None, &mut out);
        // On a horizontal layer the left and right ends are the sides; the ends across lie
        // across the wires. Ahead is the spacing between two ends (300).
        assert_eq!(
            out,
            [
                (rect(50, -100, 350, 100), Side::Hi),
                (rect(-350, -100, -50, 100), Side::Lo),
                (rect(-100, 50, 100, 350), Side::Across),
                (rect(-100, -350, 100, -50), Side::Across),
            ]
        );
        // The body of a wire passing is not an end: the spacing ahead is the plain one (100).
        out.clear();
        end_regions_sided(&t, 0, pad, true, true, None, &mut out);
        assert_eq!(out[0], (rect(50, -100, 150, 100), Side::Hi));
        // On a vertical layer the bottom and top are the sides.
        out.clear();
        end_regions_sided(&t, 0, pad, false, false, None, &mut out);
        assert_eq!(out[2], (rect(-100, 50, 100, 350), Side::Hi));
        assert_eq!(out[3], (rect(-100, -350, 100, -50), Side::Lo));
    }

    #[test]
    fn a_pad_is_marked_on_the_side_that_faces_another_owners_end_only() {
        let t = tech_end_to_end();
        let tracks: Vec<i32> = (0..10).map(|k| 100 + 200 * k).collect();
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
            ends: true,
            hops: false,
            extent: 0,
        };
        let uses: Vec<LayerUse> = (0..2)
            .map(|_| LayerUse {
                forced: Vec::new(),
                coords: Vec::new(),
            })
            .collect();
        // The sides of the pad at (700, 500) for a wire of owner 5 on the track y = 500.
        let sides = |wire: Rect| {
            let mut g = WindowGraph::build(&kit, rect(0, 0, 2000, 2000), (0, 0), (1, 1), &uses);
            g.mark_metal(&kit, 0, wire, 5);
            let gr = &g.grids[0];
            let i = gr.lines.binary_search(&500).unwrap() as u32;
            let c = gr.coords.binary_search(&700).unwrap() as u32;
            let n = gr.node(i, c) as usize;
            (
                g.marks.end_at(n, END_UP, false),
                g.marks.end_at(n, END_UP, true),
            )
        };
        // The wire starts 250 beyond the pad's right edge: inside the 300 between two ends.
        assert_eq!(sides(rect(1000, 450, 1600, 550)), (EMPTY, 5));
        // The wire ends 250 before the pad's left edge.
        assert_eq!(sides(rect(100, 450, 400, 550)), (5, EMPTY));
        // Beyond the 300 between two ends there is no mark.
        assert_eq!(sides(rect(1200, 450, 1600, 550)), (EMPTY, EMPTY));
    }

    /// A rule with 100 spacing, `ENDTOEND` 300 and a parallel-edge spacing of 250 for ends
    /// under 150.
    fn tech_end_prl() -> Tech {
        let (layers, mut rules) = tech_layers();
        rules[0].eol_spacing.push(sc_db::library::EolSpacing {
            space: 100,
            eol_width: 150,
            exact_width: false,
            wrong_dir_space: None,
            opposite_width: None,
            within: 50,
            wrong_dir_within: None,
            same_mask: false,
            end_prl: Some((250, 60)),
            end_to_end: Some(sc_db::library::EolEndToEnd {
                space: 300,
                cut_space: None,
                extension: None,
                other_end_width: None,
            }),
            length: None,
            parallel_edge: None,
            enclose_cut: None,
        });
        Tech::new(&layers, &rules, 1000, 1).0
    }

    #[test]
    fn the_parallel_edge_spacing_is_the_box_of_the_body_of_a_wire_too() {
        let t = tech_end_prl();
        let wire = rect(100, 450, 700, 550);
        let mut out = Vec::new();
        end_regions(&t, 0, wire, true, &mut out);
        // The checker's box of an end takes the larger of the spacing and the parallel-edge
        // spacing for every edge facing it: 250 ahead of the right end, not the plain 100.
        assert_eq!(out[0], rect(700, 400, 950, 600));
    }

    #[test]
    fn the_end_to_end_spacing_applies_to_a_facing_end_and_not_to_a_wide_edge() {
        let t = tech_end_to_end();
        let pad = rect(-50, -50, 50, 50);
        let ahead = |facing: Rect| {
            let mut out = Vec::new();
            end_regions_sided(&t, 0, pad, true, false, Some(facing), &mut out);
            out[0].0.hi.x
        };
        // A wire end 100 high faces the pad: end to end, 300 from the pad's right edge (50).
        assert_eq!(ahead(rect(0, 0, 400, 100)), 350);
        // A shape 300 high is no end: the plain spacing, 100.
        assert_eq!(ahead(rect(0, 0, 400, 300)), 150);
    }
}
