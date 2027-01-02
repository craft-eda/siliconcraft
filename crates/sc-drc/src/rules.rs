//! The rules of a technology in the form the checks and the router read, and the rule queries
//! (extension point E7 of the routing design): one implementation of every rule value.
//!
//! [`Tech::new`] compiles the stored layer rules of the library (`LayerRules`, LEF/DEF 6.0
//! chapters 2 and 5) into one [`LayerTech`] per library layer. A stored rule the checks do not
//! check gives one note `DRC0101` naming the layer and the statement; it is never dropped
//! quietly. A new rule source (the `LEF58_*` properties) adds a field to [`LayerTech`], fills it
//! here and adds its check in `check.rs`; the router and the checker read the same field.
//!
//! [`Tech::spacing`] is the one query of the spacing between two shapes: the classic statements
//! and the `LEF58_SPACINGTABLE` tables of routing layers ([`Tables`]). The checker, the router,
//! track assignment and the power grid call it.
//!
//! The meanings follow the LEF/DEF 6.0 reference:
//! - `SPACINGTABLE PARALLELRUNLENGTH`: row `i` applies when the width is greater than
//!   `widths[i]` (row 0 always), column `j` when the parallel run length is greater than
//!   `lengths[j]` (column 0 always); the width is that of the wider shape (p374, p377).
//! - `SPACING s RANGE lo hi`: `s` between shapes of different owners when the width of either
//!   is in `[lo, hi]` (p332).
//! - `ENDOFLINE w WITHIN d [PARALLELEDGE ps WITHIN pd [TWOEDGES]]` (p332).
//! - Cut `SPACING s [CENTERTOCENTER] [SAMENET]` (p108).
//! - `ENCLOSURE [ABOVE|BELOW] o1 o2 [WIDTH w]` (p103).
//! - `AREA`, `MINENCLOSEDAREA`, `MINSTEP l [MAXEDGES n]` (p318, p323, p325); the
//!   `LEF58_AREA` rules in `area.rs`.
//! - The `LEF58_*` property rules (LEF/DEF 5.8): their types live in the library and the clauses
//!   the checker reads are listed in `Tech::new`; another clause gives the note.
//!
//! Masks: [`Tech::new`] reads them. A mask clause is exact on a layer with several masks
//! ([`Tech::masks_of`] above 1): it holds for the shapes whose masks are known to meet it, and
//! says nothing about a shape without a mask, which is a violation of its own. A clause on a
//! layer with one mask, and every clause on a layer whose masks are not read
//! ([`Tech::ignoring_masks`], and the layers that [`Tech::reading_masks`] leaves out), keeps the
//! reading without masks and its note.

use std::collections::BTreeSet;

use craft_api::diag::Diagnostic;
use craft_core::geom::{Dbu, Rect};
use craft_core::mask::Mask;
use craft_db::library::{
    AdjacentCuts, AreaRule, CornerKind, CornerSpacing, CutClass, CutClassRef, CutEnclosure,
    CutEnclosureKind, CutSameKind, CutSpacing, CutSpacingTable, Direction, EnclosureSide,
    EolEnclosure, EolKeepOut, EolLength, KeepOutLineEnd, KeepOutMask, Layer, LayerKind, LayerRules,
    LineEndGap, MinimumCut, RangeThen, RightWayOnGridOnly, RoutingSpacingTable, RoutingTableKind,
    SpacingRule, SpacingTable, area_dbu2,
};

use crate::adjacent::AdjacentRule;
use crate::check::axis;
use crate::codes::{
    ADJACENT_MASK_UNKNOWN, AREA_MASK_UNKNOWN, ENCLOSURE_MASK_UNKNOWN, RULE_NOT_CHECKED,
};
use crate::eol_enclosure::{cuts_beside, reach};
use crate::eol_keepout;
pub use crate::tables::Tables;

/// The axis along which a gap between two shapes is measured.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Axis {
    /// The gap is along x.
    X,
    /// The gap is along y.
    Y,
}

impl Axis {
    /// The axis along the wires of a layer whose preferred direction is horizontal
    /// (`horizontal`) or vertical.
    #[must_use]
    pub fn along(horizontal: bool) -> Axis {
        if horizontal { Axis::X } else { Axis::Y }
    }

    /// The other axis.
    #[must_use]
    pub fn other(self) -> Axis {
        match self {
            Axis::X => Axis::Y,
            Axis::Y => Axis::X,
        }
    }
}

/// The edge of a shape that faces the other one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FacingEdge {
    /// The caller does not know the edge.
    Unknown,
    /// It is no end of line: a corner of it is not convex.
    NoLineEnd,
    /// An edge of this length between two convex corners: an end of line for a rule whose
    /// width is above it.
    LineEnd(i64),
}

/// What a caller knows about two shapes and the gap between them along one axis. A pair that
/// is apart along both axes is asked about once per axis. A value the caller does not know is
/// `None` or [`FacingEdge::Unknown`], and the answer is then the largest over every value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SpacingPair {
    /// The axis of the gap.
    pub axis: Axis,
    /// The width of each shape: its smaller extent.
    pub width: [i64; 2],
    /// The span length of each shape: its extent along `axis`.
    pub span: [Option<i64>; 2],
    /// The edge of each shape that faces the other across the gap.
    pub edge: [FacingEdge; 2],
    /// The parallel run length: the overlap of the shapes along the other axis, negative when
    /// they are apart along it.
    pub run: Option<i64>,
    /// The gap along `axis`. With it, the allowances that depend on the gap are applied: a
    /// table whose allowance holds asks for nothing. Without it they are not.
    pub gap: Option<i64>,
    /// True when the shapes have different owners (the `RANGE` rules apply only then).
    pub different: bool,
    /// The mask of each shape. A table with `SAMEMASK` or `MASK` applies only when both are
    /// known and meet its clause, so an unknown mask (`None`) is never guessed.
    pub mask: [Mask; 2],
}

impl SpacingPair {
    /// Two shapes of two owners and widths `width1` and `width2` about which nothing else is
    /// known.
    #[must_use]
    pub fn unknown(axis: Axis, width1: i64, width2: i64) -> Self {
        SpacingPair {
            axis,
            width: [width1, width2],
            span: [None, None],
            edge: [FacingEdge::Unknown; 2],
            run: None,
            gap: None,
            different: true,
            mask: [None, None],
        }
    }
}

/// The spacing a pair needs along an axis, by the way it is measured. A pair violates it when
/// the distance between the shapes is below `euclid`, or the gap along the axis is below
/// `maxxy` (a negative run length, the `MAXXY` style).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Required {
    /// The distance between the shapes, corner to corner when they are apart along both axes.
    pub euclid: i64,
    /// The gap along the axis.
    pub maxxy: i64,
}

impl Required {
    /// The larger of the two: the spacing for a caller that keeps a rectangle free.
    #[must_use]
    pub fn largest(self) -> i64 {
        self.euclid.max(self.maxxy)
    }
}

/// A `SPACINGTABLE PARALLELRUNLENGTH` in DBU.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PrlTable {
    /// The widths, one per row, ascending.
    pub widths: Vec<Dbu>,
    /// The parallel run lengths, one per column, ascending.
    pub lengths: Vec<Dbu>,
    /// The spacings, row by row.
    pub spacing: Vec<Dbu>,
}

impl PrlTable {
    /// The last index whose threshold is below `v`, else 0 (the row or column that applies).
    fn index(thresholds: &[Dbu], v: i64) -> usize {
        thresholds
            .iter()
            .rposition(|&t| i64::from(t) < v)
            .unwrap_or(0)
    }

    /// The spacing for a width and a parallel run length.
    #[must_use]
    pub fn find(&self, width: i64, prl: i64) -> Dbu {
        let r = Self::index(&self.widths, width);
        let c = Self::index(&self.lengths, prl);
        self.spacing
            .get(r * self.lengths.len() + c)
            .copied()
            .unwrap_or(0)
    }

    /// The largest spacing of the table.
    #[must_use]
    pub fn max(&self) -> Dbu {
        self.spacing.iter().copied().max().unwrap_or(0)
    }
}

/// An `ENDOFLINE` spacing rule.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Eol {
    /// The spacing in front of the line end.
    pub space: Dbu,
    /// A line end is an edge shorter than this.
    pub width: Dbu,
    /// How far beside the line end the spacing applies.
    pub within: Dbu,
    /// The `PARALLELEDGE` clause: spacing, distance and `TWOEDGES`.
    pub parallel: Option<(Dbu, Dbu, bool)>,
    /// True for a `LEF58_SPACING` rule.
    pub lef58: bool,
    /// `WRONGDIRSPACING`.
    pub wrong_dir_space: Option<Dbu>,
    /// `ENDPRLSPACING`: spacing and run length.
    pub end_prl: Option<(Dbu, Dbu)>,
    /// `ENDTOEND`.
    pub end_to_end: Option<EndToEnd>,
    /// `MAXLENGTH` or `MINLENGTH`: length, true for the first, and `TWOSIDES`.
    pub length: Option<(Dbu, bool, bool)>,
    /// `SAMEMASK`: only against an edge of the mask of the line end.
    pub same_mask: bool,
    /// `PARALLELSAMEMASK`: only a parallel edge of the mask of the line end counts.
    pub parallel_same_mask: bool,
}

/// `ENDTOEND` of an end-of-line rule.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EndToEnd {
    /// The spacing between two line ends.
    pub space: Dbu,
    /// `EXTENSION`.
    pub extension: Option<Dbu>,
}

/// A `MINSTEP` rule without a corner kind or a length sum.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MinStep {
    /// Edges shorter than this are short.
    pub length: Dbu,
    /// The most short edges allowed in a row; `None`: none allowed.
    pub max_edges: Option<u32>,
}

/// A cut layer `SPACING` rule without a further clause.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CutRule {
    /// The spacing.
    pub min: Dbu,
    /// `CENTERTOCENTER`.
    pub center_to_center: bool,
    /// `SAMENET`: the rule is for cuts of one owner.
    pub same_net: bool,
}

impl CutRule {
    /// True when the cuts `a` and `b`, which do not touch, are closer than the rule allows. The
    /// checker and the router share this test.
    #[must_use]
    pub fn broken_by(&self, a: Rect, b: Rect) -> bool {
        let s = i64::from(self.min);
        if self.center_to_center {
            // In half units, so that a centre between two units is exact.
            let mid = |lo: Dbu, hi: Dbu| i64::from(lo) + i64::from(hi);
            let x = mid(a.lo.x, a.hi.x) - mid(b.lo.x, b.hi.x);
            let y = mid(a.lo.y, a.hi.y) - mid(b.lo.y, b.hi.y);
            x * x + y * y < 4 * s * s
        } else {
            let (x, _) = axis(a.lo.x, a.hi.x, b.lo.x, b.hi.x);
            let (y, _) = axis(a.lo.y, a.hi.y, b.lo.y, b.hi.y);
            x * x + y * y < s * s
        }
    }
}

/// The side of an enclosure rule.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Side {
    /// The layer below the cut.
    Below,
    /// The layer above the cut.
    Above,
}

/// An `ENCLOSURE` rule of a cut layer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Enclosure {
    /// The side, `None` for both.
    pub side: Option<Side>,
    /// The overhang on two opposite sides.
    pub overhang1: Dbu,
    /// The overhang on the other two sides.
    pub overhang2: Dbu,
    /// `WIDTH`: the rule is for metal at least this wide.
    pub width: Option<Dbu>,
}

impl Enclosure {
    /// True when `metal` encloses `cut` with this rule's overhangs, in either orientation.
    #[must_use]
    pub fn holds(&self, cut: Rect, metal: Rect) -> bool {
        let (o1, o2) = (i64::from(self.overhang1), i64::from(self.overhang2));
        let l = i64::from(cut.lo.x) - i64::from(metal.lo.x);
        let r = i64::from(metal.hi.x) - i64::from(cut.hi.x);
        let b = i64::from(cut.lo.y) - i64::from(metal.lo.y);
        let t = i64::from(metal.hi.y) - i64::from(cut.hi.y);
        let (x, y) = (l.min(r), b.min(t));
        (x >= o1 && y >= o2) || (x >= o2 && y >= o1)
    }
}

/// The rules of one layer.
#[derive(Clone, Debug, PartialEq)]
pub struct LayerTech {
    /// The layer name.
    pub name: String,
    /// Its kind.
    pub kind: LayerKind,
    /// The number of masks the checks read on the layer: 1 for a layer with one mask and for a
    /// technology that ignores masks.
    pub masks: u8,
    /// Its default wire width (LEF `WIDTH` of a routing layer, the cut size of a cut layer).
    pub width: Dbu,
    /// `WIDTH` (routing layer) or `MINWIDTH`, the larger: the minimum width.
    pub min_width: Option<Dbu>,
    /// `AREA` in DBU squared, rounded to the nearest unit.
    pub min_area: Option<i64>,
    /// The `LEF58_AREA` rules, each with its `minArea` in DBU squared. They hold beside
    /// `min_area`; see [`LayerTech::required_area`].
    pub area_rules: Vec<(i64, AreaRule)>,
    /// The `LEF58_ENCLOSUREWITHEOL` rules of a routing layer (`eol_enclosure.rs`).
    pub eol_enclosure: Vec<EolEnclosure>,
    /// The cut layers below and above a routing layer with such rules.
    pub cuts_beside: [Option<usize>; 2],
    /// How far from a cut a shape can lie that decides about such a rule; 0 without rules.
    pub eol_enclosure_reach: Dbu,
    /// The `SPACINGTABLE PARALLELRUNLENGTH` (the first).
    pub prl: Option<PrlTable>,
    /// The largest plain `SPACING` of a routing layer.
    pub plain: Option<Dbu>,
    /// The `SPACING s RANGE lo hi` rules without a further clause: `(lo, hi, s)`.
    pub ranges: Vec<(Dbu, Dbu, Dbu)>,
    /// The `ENDOFLINE` rules.
    pub eol: Vec<Eol>,
    /// The `MINSTEP` rules this checker checks.
    pub min_step: Vec<MinStep>,
    /// The `MINENCLOSEDAREA` rules without `WIDTH`, in DBU squared.
    pub min_enclosed_area: Vec<i64>,
    /// The cut `SPACING` rules without a further clause.
    pub cut: Vec<CutRule>,
    /// The `ENCLOSURE` rules of a cut layer.
    pub enclosure: Vec<Enclosure>,
    /// The adjacent cut rules of a cut layer (`adjacent.rs`).
    pub adjacent: Vec<AdjacentRule>,
    /// How far from a cut a cut can lie that decides about such a rule; 0 without rules.
    pub adjacent_reach: Dbu,
    /// True for a horizontal preferred direction.
    pub horizontal: bool,
    /// The `LEF58_SPACING` end-of-line rules this checker checks.
    pub lef58_eol: Vec<Eol>,
    /// The `LEF58_EOLKEEPOUT` rules.
    pub eol_keepout: Vec<EolKeepOut>,
    /// The room that `eol_keepout` wants at a line end ([`Tech::line_end_clear`]).
    pub line_end_rooms: Vec<eol_keepout::Room>,
    /// The `LEF58_LINEENDGAP` conditions without `MASK`.
    pub line_end_gaps: Vec<LineEndGap>,
    /// The `LEF58_CORNERSPACING` rules, the convex ones.
    pub corner_spacing: Vec<CornerSpacing>,
    /// `LEF58_RECTONLY`.
    pub rect_only: bool,
    /// `LEF58_RIGHTWAYONGRIDONLY` without `CHECKMASK`: wires in the preferred direction lie
    /// on a track of the layer.
    pub right_way_on_grid: Option<RightWayOnGridOnly>,
    /// The layer has a rule for wires against its direction that this checker does not
    /// check: a `LEF58_WIDTHTABLE` with `WRONGDIRECTION` or a `LEF58_SPACING` with
    /// `WRONGDIRECTION`, or a width of its own for such wires, which [`Tech::new`] does not know.
    pub wrong_direction_rules: bool,
    /// The `MINIMUMCUT` rules.
    pub minimum_cut: Vec<MinimumCut>,
    /// The `LEF58_CUTCLASS` classes.
    pub cut_classes: Vec<CutClass>,
    /// The `LEF58_SPACINGTABLE` tables this checker checks.
    pub cut_tables: Vec<CutSpacingTable>,
    /// The cut layer below a cut layer with `LEF58_SPACINGTABLE ... LAYER` tables, the second
    /// layer of those tables; `None` without such a table.
    pub cut_below: Option<usize>,
    /// The `LAYER` tables this checker checks, between this cut layer and `cut_below`.
    pub cut_below_tables: Vec<CutSpacingTable>,
    /// The cut layer above that has `LAYER` tables with this one.
    pub cut_above: Option<usize>,
    /// The largest spacing in the `LAYER` tables of this layer with the layer below or above;
    /// 0 without them.
    pub cut_pair_reach: Dbu,
    /// The `LEF58_ENCLOSURE` rules this checker checks.
    pub cut_enclosure: Vec<CutEnclosure>,
    /// The `LEF58_SPACINGTABLE` tables of a routing layer this checker checks.
    pub tables: Option<Box<Tables>>,
}

/// [`LayerTech::adjacent_reach`]: the distances of the rules and twice the largest cut, since
/// the markers of a pair lie within a cut of either.
fn adjacent_reach(t: &LayerTech) -> Dbu {
    let cut = t
        .cut_classes
        .iter()
        .map(|k| k.width.max(k.length.unwrap_or(k.width)))
        .fold(t.width, Dbu::max);
    t.adjacent
        .iter()
        .map(|a| {
            let r = &a.rule;
            let run = r.prl.map_or(0, |p| p.prl.saturating_neg().max(0));
            r.spacing
                .saturating_add(r.within)
                .saturating_add(run)
                .saturating_add(cut.saturating_mul(2))
        })
        .max()
        .unwrap_or(0)
}

/// The largest spacing of the cut spacing tables `tables`: their defaults and entries.
pub(crate) fn largest(tables: &[CutSpacingTable]) -> Dbu {
    let mut r = 0;
    for c in tables {
        r = r.max(c.default.unwrap_or(0));
        for e in &c.entries {
            r = r.max(e.spacing1.unwrap_or(0)).max(e.spacing2.unwrap_or(0));
        }
    }
    r
}

/// The statement or clause for which the `LAYER` table `c` of a layer of kind `kind` is not
/// checked, or `None`. `below` is the cut layer below.
fn unchecked_layer_table(
    c: &CutSpacingTable,
    kind: LayerKind,
    below: Option<usize>,
    exact: bool,
) -> Option<&'static str> {
    let second = c.layer.as_ref()?;
    if kind != LayerKind::Cut || below != Some(second.layer.index()) {
        Some("LEF58_SPACINGTABLE LAYER that is not the cut layer below")
    } else if c.center_and_edge.is_some() {
        Some("LEF58_SPACINGTABLE LAYER CENTERANDEDGE")
    } else if c.same == Some(CutSameKind::Via) {
        Some("LEF58_SPACINGTABLE LAYER SAMEVIA")
    } else if c.same_mask && !exact {
        Some("LEF58_SPACINGTABLE LAYER SAMEMASK")
    } else {
        None
    }
}

/// True when the `LAYER` table `c` names `ALL` for a layer that has cut classes: its own
/// (columns and first class of a pair) or the second (rows and second class).
fn all_on_classes(c: &CutSpacingTable, own: &LayerRules, second: Option<&LayerRules>) -> bool {
    let pairs = c.center_to_center.iter().copied().chain(
        c.prl
            .iter()
            .flat_map(|p| p.pairs.iter().map(|x| (x.0, x.1))),
    );
    let all = |r: &CutClassRef| r.class == CutClassRef::ALL;
    let first = c.cols.iter().any(all) || pairs.clone().any(|p| all(&p.0));
    let other = c.rows.iter().any(all) || pairs.clone().any(|p| all(&p.1));
    (first && !own.cut_classes.is_empty())
        || (other && second.is_some_and(|s| !s.cut_classes.is_empty()))
}

/// How far metal reaches past each edge of a cut, `[left, right, bottom, top]`, in DBU:
/// negative or [`NO_METAL`] where it does not cover the edge.
pub type Overhang = [i64; 4];

/// The [`Overhang`] of an edge of a cut that no metal holds.
pub const NO_METAL: i64 = i64::MIN;

/// The rules of a technology.
#[derive(Clone, Debug, PartialEq)]
pub struct Tech {
    /// The manufacturing grid in DBU; 0 or 1 for none.
    pub grid: Dbu,
    /// One entry per library layer, in layer order.
    pub layers: Vec<LayerTech>,
    /// Take every enclosure that a clause of a `LAYER` cut table asks for as met, whatever
    /// metal is there ([`Tech::cut_layers_hit`]): for a check of shapes to which a route
    /// still adds metal, such as pin access. False after [`Tech::new`].
    pub unknown_enclosure: bool,
    /// The power and ground nets, by row, for `EXCEPTSAMEPGNET` of an adjacent cut rule
    /// ([`Tech::wants_supply_nets`]). A net that is not here is taken as a signal net, which is
    /// stricter. Empty after [`Tech::new`].
    pub supply_nets: BTreeSet<u32>,
    /// Shapes, by layer and rectangle, whose mask the design database does not keep
    /// ([`crate::extract::io_pin_shapes`]): having none is no violation of theirs. Empty after
    /// [`Tech::new`].
    pub mask_unrecorded: BTreeSet<(u16, Rect)>,
}

impl Tech {
    /// The rules of a library set for what gives its wires no mask, such as pin access and the antenna repair
    /// ([`Tech::ignoring_masks`]).
    #[must_use]
    pub fn for_router(libs: &craft_db::LibSet) -> (Tech, Vec<Diagnostic>) {
        Self::of_libs(libs, &|_| false)
    }

    /// The rules of a library set for a router that gives its wires masks on the library layers that `read` accepts
    /// ([`Tech::reading_masks`]).
    #[must_use]
    pub fn for_masked_router(
        libs: &craft_db::LibSet,
        read: &dyn Fn(usize) -> bool,
    ) -> (Tech, Vec<Diagnostic>) {
        Self::of_libs(libs, read)
    }

    /// The rules of a library set for a check of the finished layout, with the masks of its shapes ([`Tech::new`]).
    #[must_use]
    pub fn for_checker(libs: &craft_db::LibSet) -> (Tech, Vec<Diagnostic>) {
        Self::of_libs(libs, &|_| true)
    }

    fn of_libs(libs: &craft_db::LibSet, read: &dyn Fn(usize) -> bool) -> (Tech, Vec<Diagnostic>) {
        let (mut tech, notes) = Self::compile(
            libs.layers(),
            libs.layer_rules(),
            libs.dbu_per_micron(),
            libs.manufacturing_grid(),
            read,
        );
        tech.wrong_way_widths(libs);
        (tech, notes)
    }

    /// Marks the layers of `libs` on which a wire against the direction has another default width:
    /// a wire of the width of the layer is too narrow there.
    fn wrong_way_widths(&mut self, libs: &craft_db::LibSet) {
        for (i, l) in (0..).zip(&mut self.layers) {
            let id = craft_core::id::LayerId::new(i);
            l.wrong_direction_rules |=
                l.kind == LayerKind::Routing && libs.wire_width(id, !l.horizontal) != l.width;
        }
    }

    /// Compiles the rules of `layers` (the library layers) from `rules` (one entry per layer,
    /// or none) with `dbu_per_um` DBU per micron and the manufacturing grid `grid`. Returns
    /// the notes `DRC0101` for the stored rules that are not checked, in layer order. The
    /// checks of this technology read the masks of the shapes.
    ///
    /// The layers and rules alone do not say how wide a wire against the direction of a layer is. What has a library
    /// set takes [`Tech::for_checker`], [`Tech::for_router`] or [`Tech::for_masked_router`].
    #[must_use]
    pub fn new(
        layers: &[Layer],
        rules: &[LayerRules],
        dbu_per_um: u32,
        grid: Dbu,
    ) -> (Tech, Vec<Diagnostic>) {
        Self::compile(layers, rules, dbu_per_um, grid, &|_| true)
    }

    /// [`Tech::new`] with masks read only on the library layers that `read` accepts, for a
    /// router that gives its wires masks there. Every other layer is as in
    /// [`Tech::ignoring_masks`].
    #[must_use]
    pub fn reading_masks(
        layers: &[Layer],
        rules: &[LayerRules],
        dbu_per_um: u32,
        grid: Dbu,
        read: &dyn Fn(usize) -> bool,
    ) -> (Tech, Vec<Diagnostic>) {
        Self::compile(layers, rules, dbu_per_um, grid, read)
    }

    /// [`Tech::new`] without masks: for a caller that gives its wires none, such as pin access
    /// and the antenna repair. No rule asks for a mask, a mask clause holds for every mask or
    /// is not checked, and the notes say so.
    #[must_use]
    pub fn ignoring_masks(
        layers: &[Layer],
        rules: &[LayerRules],
        dbu_per_um: u32,
        grid: Dbu,
    ) -> (Tech, Vec<Diagnostic>) {
        Self::compile(layers, rules, dbu_per_um, grid, &|_| false)
    }

    #[allow(
        clippy::too_many_lines,
        reason = "one arm per stored rule, in the order of the rule model"
    )]
    fn compile(
        layers: &[Layer],
        rules: &[LayerRules],
        dbu_per_um: u32,
        grid: Dbu,
        read_masks: &dyn Fn(usize) -> bool,
    ) -> (Tech, Vec<Diagnostic>) {
        // The masks the checks read on a layer.
        let masks_on = |i: usize| -> u8 {
            let n = layers
                .get(i)
                .filter(|_| read_masks(i))
                .map_or(1, Layer::mask_count);
            u8::try_from(n.max(1)).unwrap_or(u8::MAX)
        };
        let mut notes = Vec::new();
        let mut out = Vec::with_capacity(layers.len());
        let empty = LayerRules::default();
        for (i, l) in layers.iter().enumerate() {
            let r = rules.get(i).unwrap_or(&empty);
            let mut lost: Vec<&'static str> = Vec::new();
            let mut skip = |name: &'static str| {
                if !lost.contains(&name) {
                    lost.push(name);
                }
            };
            let routing = l.kind == LayerKind::Routing;
            let masks = masks_on(i);
            let exact = masks > 1;
            if l.masks.is_some() && !read_masks(i) {
                skip("MASK (the masks of the layer)");
            }
            if !exact && r.eol_keepout.iter().any(|k| k.mask.is_some()) {
                // The rule is checked, on wires of every mask.
                skip("LEF58_EOLKEEPOUT MASK, DIFFMASK or SAMEMASK (the mask part)");
            }
            let line_end_gaps: Vec<LineEndGap> = r
                .line_end_gaps
                .iter()
                .filter(|g| exact || g.mask.is_none())
                .cloned()
                .collect();
            if line_end_gaps.len() < r.line_end_gaps.len() {
                skip("LEF58_LINEENDGAP MASK (the condition is never met)");
            }
            if line_end_gaps.is_empty()
                && r.eol_keepout
                    .iter()
                    .any(|k| k.clauses.line_end == Some(KeepOutLineEnd::Gap))
            {
                skip("LEF58_EOLKEEPOUT EXCEPTLINEENDGAP (no LEF58_LINEENDGAP holds on the layer)");
            }
            let mut eol_keepout = r.eol_keepout.clone();
            // `TWOSIDES` asks for other masks beside the line end and `SAMEMASK` for the same
            // one: the reference does not say what both mean together.
            for k in eol_keepout.iter_mut().filter(|_| exact) {
                if matches!(
                    k.mask,
                    Some(KeepOutMask::Number {
                        two_sides: true,
                        same_mask: true,
                        ..
                    })
                ) {
                    skip("LEF58_EOLKEEPOUT MASK with TWOSIDES and SAMEMASK (the mask part)");
                    k.mask = None;
                }
            }
            // Without a direction no edge is in the preferred one: the rule takes both.
            if l.direction.is_none() && eol_keepout.iter().any(|k| k.clauses.way.is_some()) {
                skip("LEF58_EOLKEEPOUT RIGHTWAYONLY or WRONGWAYONLY (a layer without DIRECTION)");
                for k in &mut eol_keepout {
                    k.clauses.way = None;
                }
            }
            let mut t = LayerTech {
                name: l.name.clone(),
                kind: l.kind,
                masks,
                width: l.width,
                min_width: None,
                min_area: r.area_um2.and_then(|a| area_dbu2(a, dbu_per_um)),
                area_rules: Vec::new(),
                eol_enclosure: Vec::new(),
                cuts_beside: [None, None],
                eol_enclosure_reach: 0,
                prl: None,
                plain: None,
                ranges: Vec::new(),
                eol: Vec::new(),
                min_step: Vec::new(),
                min_enclosed_area: Vec::new(),
                cut: Vec::new(),
                enclosure: Vec::new(),
                adjacent: Vec::new(),
                adjacent_reach: 0,
                horizontal: l.direction == Some(Direction::Horizontal),
                lef58_eol: Vec::new(),
                line_end_rooms: eol_keepout::rooms(&eol_keepout),
                eol_keepout,
                line_end_gaps,
                corner_spacing: Vec::new(),
                rect_only: routing && r.rect_only.is_some(),
                right_way_on_grid: r.right_way_on_grid_only.filter(|_| routing),
                wrong_direction_rules: routing
                    && (r.wrong_direction_spacing
                        || r.width_tables.iter().any(|w| w.wrong_direction)),
                minimum_cut: r.minimum_cut.clone(),
                cut_classes: r.cut_classes.clone(),
                cut_tables: Vec::new(),
                cut_below: None,
                cut_below_tables: Vec::new(),
                cut_above: None,
                cut_pair_reach: 0,
                cut_enclosure: Vec::new(),
                tables: None,
            };
            let mut checked: Vec<&RoutingSpacingTable> = Vec::new();
            for st in &r.routing_spacing_tables {
                let (form, masked) = match &st.kind {
                    RoutingTableKind::ParallelRunLength { .. } => (
                        [
                            "LEF58_SPACINGTABLE PARALLELRUNLENGTH",
                            "LEF58_SPACINGTABLE PARALLELRUNLENGTH with SAMEMASK",
                        ],
                        st.same_mask,
                    ),
                    RoutingTableKind::TwoWidths { mask, .. } => (
                        [
                            "LEF58_SPACINGTABLE TWOWIDTHS",
                            "LEF58_SPACINGTABLE TWOWIDTHS with SAMEMASK or MASK",
                        ],
                        st.same_mask || mask.is_some(),
                    ),
                    RoutingTableKind::DirectionalSpanLength(_) => (
                        [
                            "LEF58_SPACINGTABLE DIRECTIONALSPANLENGTH",
                            "LEF58_SPACINGTABLE DIRECTIONALSPANLENGTH with SAMEMASK",
                        ],
                        st.same_mask,
                    ),
                };
                if masked && !exact {
                    skip(form[1]);
                } else if !routing || st.fault().is_some() {
                    skip(form[0]);
                } else {
                    checked.push(st);
                }
            }
            let direction = l.direction.map(|d| Axis::along(d == Direction::Horizontal));
            t.tables = Tables::new(&checked, direction).map(Box::new);
            for e in &r.eol_spacing {
                let par = e.parallel_edge.as_ref();
                let plain_par = par.is_none_or(|p| {
                    !p.subtract_eol_width
                        && p.prl.is_none()
                        && p.min_length.is_none()
                        && !p.same_metal
                        && !p.non_eol_corner_only
                        && (exact || !p.parallel_same_mask)
                });
                let plain_end = e.end_to_end.as_ref().is_none_or(|t| {
                    t.cut_space.is_none()
                        && t.other_end_width.is_none()
                        && t.extension.as_ref().is_none_or(|x| x.1.is_none())
                });
                if e.exact_width
                    || e.opposite_width.is_some()
                    || e.wrong_dir_within.is_some()
                    || (e.same_mask && !exact)
                    || e.enclose_cut.is_some()
                    || !plain_par
                    || !plain_end
                {
                    skip("LEF58_SPACING ENDOFLINE clause");
                    continue;
                }
                t.lef58_eol.push(Eol {
                    space: e.space,
                    width: e.eol_width,
                    within: e.within,
                    parallel: par.map(|p| (p.space, p.within, p.two_edges)),
                    lef58: true,
                    wrong_dir_space: e.wrong_dir_space,
                    end_prl: e.end_prl,
                    end_to_end: e.end_to_end.as_ref().map(|x| EndToEnd {
                        space: x.space,
                        extension: x.extension.as_ref().map(|y| y.0),
                    }),
                    length: e.length.as_ref().map(|x| match x {
                        EolLength::Max(v) => (*v, true, false),
                        EolLength::Min { length, two_sides } => (*length, false, *two_sides),
                    }),
                    same_mask: e.same_mask,
                    parallel_same_mask: par.is_some_and(|p| p.parallel_same_mask),
                });
            }
            for c in &r.corner_spacing {
                let plain = match &c.corner {
                    CornerKind::Convex { same_mask, .. } => exact || !*same_mask,
                    CornerKind::Concave { .. } => false,
                };
                if plain && c.except_same.is_none() {
                    t.corner_spacing.push(c.clone());
                } else {
                    skip("LEF58_CORNERSPACING clause");
                }
            }
            // The cut layer below this one, the only second layer of a `LAYER` table.
            let cut_below = (0..i).rev().find(|&k| layers[k].kind == LayerKind::Cut);
            for c in &r.cut_spacing_tables {
                if let Some(second) = &c.layer {
                    if let Some(why) = unchecked_layer_table(c, l.kind, cut_below, exact) {
                        skip(why);
                        continue;
                    }
                    if all_on_classes(c, r, rules.get(second.layer.index())) {
                        skip("LEF58_SPACINGTABLE LAYER with ALL on a layer with cut classes");
                        continue;
                    }
                    if second.no_stack && c.same.is_none() {
                        // The table is ignored for one net, so there is nothing to forbid.
                        skip("LEF58_SPACINGTABLE LAYER NOSTACK without SAMENET or SAMEMETAL");
                    }
                    t.cut_below = cut_below;
                    t.cut_below_tables.push(c.clone());
                } else if c.center_and_edge.is_some() || c.same == Some(CutSameKind::Via) {
                    skip("LEF58_SPACINGTABLE clause");
                } else if c.same_mask && !exact {
                    skip("LEF58_SPACINGTABLE CUTCLASS with SAMEMASK");
                } else {
                    t.cut_tables.push(c.clone());
                }
            }
            for c in &r.cut_enclosure {
                match (&c.kind, c.cut_class, &c.width) {
                    (CutEnclosureKind::Eol { .. }, _, _) | (_, None, _) => {
                        skip("LEF58_ENCLOSURE EOL or without a class");
                    }
                    (_, _, Some(w)) if w.except_extra_cut.is_some() => {
                        skip("LEF58_ENCLOSURE EXCEPTEXTRACUT");
                    }
                    _ => t.cut_enclosure.push(c.clone()),
                }
            }
            if l.kind == LayerKind::Cut {
                t.adjacent
                    .extend(r.adjacent_cuts.iter().map(|a| AdjacentRule {
                        rule: a.clone(),
                        same_net: false,
                    }));
            } else if !r.adjacent_cuts.is_empty() {
                skip("LEF58_SPACING ADJACENTCUTS on a layer that is no cut layer");
            }
            // `METALMASK` is a clause about the routing layers beside the cut layer.
            let beside_exact = |side: Option<EnclosureSide>| {
                let below = (0..i).rev().find(|&k| layers[k].kind == LayerKind::Routing);
                let above = (i + 1..layers.len()).find(|&k| layers[k].kind == LayerKind::Routing);
                [(EnclosureSide::Below, below), (EnclosureSide::Above, above)]
                    .into_iter()
                    .filter(|(s, _)| side.is_none_or(|x| x == *s))
                    .all(|(_, k)| k.is_none_or(|k| masks_on(k) > 1))
            };
            if t.adjacent.iter().any(|a| {
                a.rule
                    .enclosure
                    .is_some_and(|e| e.mask.is_some() && !beside_exact(e.side))
            }) {
                notes.push(Diagnostic::new(
                    ADJACENT_MASK_UNKNOWN,
                    format!(
                        "layer `{}`: `ADJACENTCUTS ... METALMASK` rules are checked on shapes of unknown mask, so they hold for metal of every mask",
                        l.name
                    ),
                ));
            }
            if !r.width_tables.is_empty() {
                skip("LEF58_WIDTHTABLE");
            }
            if r.right_way_on_grid_only.is_some_and(|g| g.check_mask) && routing {
                skip(if exact {
                    // The reference lets a wider wire take the other mask where that blocks
                    // fewer tracks, which the checker does not judge.
                    "LEF58_RIGHTWAYONGRIDONLY CHECKMASK (wires wider than the default width)"
                } else {
                    "LEF58_RIGHTWAYONGRIDONLY CHECKMASK (the mask part)"
                });
            }
            if r.right_way_on_grid_only.is_some() && !routing {
                skip("LEF58_RIGHTWAYONGRIDONLY on a layer that is no routing layer");
            }
            if r.pitch.is_some() {
                skip("LEF58_PITCH");
            }
            if !r.min_size.is_empty() {
                skip("MINSIZE");
            }
            if !r.antenna.is_empty() {
                skip("antenna");
            }
            if routing {
                let w = (l.width > 0).then_some(l.width);
                t.min_width = match (w, r.min_width) {
                    (Some(a), Some(b)) => Some(a.max(b)),
                    (a, b) => a.or(b),
                };
            } else if r.min_width.is_some() {
                skip("MINWIDTH");
            }
            if r.max_width.is_some() {
                skip("MAXWIDTH");
            }
            for s in &r.spacing {
                match &s.rule {
                    SpacingRule::Plain if routing => {
                        t.plain = Some(t.plain.map_or(s.min, |p| p.max(s.min)));
                    }
                    SpacingRule::Range {
                        lo,
                        hi,
                        then: RangeThen::None,
                    } if routing => t.ranges.push((*lo, *hi, s.min)),
                    SpacingRule::EndOfLine {
                        width,
                        within,
                        parallel,
                    } if routing => t.eol.push(Eol {
                        space: s.min,
                        width: *width,
                        within: *within,
                        parallel: parallel.as_ref().map(|p| (p.space, p.within, p.two_edges)),
                        lef58: false,
                        wrong_dir_space: None,
                        end_prl: None,
                        end_to_end: None,
                        length: None,
                        same_mask: false,
                        parallel_same_mask: false,
                    }),
                    SpacingRule::Cut {
                        center_to_center,
                        same_net,
                        kind: CutSpacing::Plain,
                    } if l.kind == LayerKind::Cut => t.cut.push(CutRule {
                        min: s.min,
                        center_to_center: *center_to_center,
                        same_net: *same_net,
                    }),
                    SpacingRule::Cut {
                        center_to_center,
                        same_net,
                        kind:
                            CutSpacing::AdjacentCuts {
                                cuts,
                                within,
                                except_same_pg,
                            },
                    } if l.kind == LayerKind::Cut => t.adjacent.push(AdjacentRule {
                        rule: AdjacentCuts {
                            spacing: s.min,
                            center_to_center: *center_to_center,
                            cuts: *cuts,
                            within: *within,
                            except_same_pg: *except_same_pg,
                            enclosure: None,
                            cut_class: None,
                            to_all: false,
                            prl: None,
                        },
                        same_net: *same_net,
                    }),
                    SpacingRule::Plain => skip("SPACING"),
                    SpacingRule::Range { then, .. } => skip(match then {
                        RangeThen::None => "SPACING RANGE",
                        RangeThen::UseLengthThreshold => "SPACING RANGE USELENGTHTHRESHOLD",
                        RangeThen::Influence { .. } => "SPACING RANGE INFLUENCE",
                        RangeThen::Range(..) => "SPACING RANGE RANGE",
                    }),
                    SpacingRule::LengthThreshold { .. } => skip("SPACING LENGTHTHRESHOLD"),
                    SpacingRule::EndOfLine { .. } => skip("SPACING ENDOFLINE"),
                    SpacingRule::SameNet { .. } => skip("SPACING SAMENET"),
                    SpacingRule::NotchLength(_) => skip("SPACING NOTCHLENGTH"),
                    SpacingRule::EndOfNotch { .. } => skip("SPACING ENDOFNOTCHWIDTH"),
                    SpacingRule::Cut { kind, .. } => skip(match kind {
                        CutSpacing::Plain => "SPACING",
                        CutSpacing::Layer { .. } => "SPACING LAYER",
                        CutSpacing::AdjacentCuts { .. } => "SPACING ADJACENTCUTS",
                        CutSpacing::ParallelOverlap => "SPACING PARALLELOVERLAP",
                        CutSpacing::Area(_) => "SPACING AREA",
                    }),
                }
            }
            for st in &r.spacing_tables {
                match st {
                    SpacingTable::ParallelRunLength {
                        lengths,
                        widths,
                        spacing,
                    } if routing && t.prl.is_none() && st.well_formed() => {
                        t.prl = Some(PrlTable {
                            widths: widths.clone(),
                            lengths: lengths.clone(),
                            spacing: spacing.clone(),
                        });
                    }
                    SpacingTable::ParallelRunLength { .. } => {
                        skip("SPACINGTABLE PARALLELRUNLENGTH");
                    }
                    SpacingTable::TwoWidths { .. } => skip("SPACINGTABLE TWOWIDTHS"),
                    SpacingTable::Influence { .. } => skip("SPACINGTABLE INFLUENCE"),
                    SpacingTable::Orthogonal { .. } => skip("SPACINGTABLE ORTHOGONAL"),
                }
            }
            for m in &r.min_step {
                let steps = matches!(m.kind, None | Some(craft_db::library::MinStepKind::Step));
                if steps && m.length_sum.is_none() && routing {
                    t.min_step.push(MinStep {
                        length: m.length,
                        max_edges: m.max_edges,
                    });
                } else {
                    skip("MINSTEP");
                }
            }
            for a in &r.area_rules {
                match area_dbu2(a.area_um2, dbu_per_um) {
                    Some(v) if routing => t.area_rules.push((v, a.clone())),
                    _ => skip("LEF58_AREA"),
                }
            }
            if !exact && t.area_rules.iter().any(|a| a.1.mask.is_some()) {
                notes.push(Diagnostic::new(
                    AREA_MASK_UNKNOWN,
                    format!(
                        "layer `{}`: `LEF58_AREA MASK` rules are checked on shapes of unknown mask, so a polygon needs the largest area of any mask",
                        l.name
                    ),
                ));
            }
            if routing {
                t.eol_enclosure.clone_from(&r.eol_enclosures);
            } else if !r.eol_enclosures.is_empty() {
                skip("LEF58_ENCLOSUREWITHEOL on a layer that is no routing layer");
            }
            if !exact && t.eol_enclosure.iter().any(|e| e.mask.is_some()) {
                notes.push(Diagnostic::new(
                    ENCLOSURE_MASK_UNKNOWN,
                    format!(
                        "layer `{}`: `LEF58_ENCLOSUREWITHEOL MASK` rules are checked on shapes of unknown mask, so they hold for metal of every mask",
                        l.name
                    ),
                ));
            }
            for m in &r.min_enclosed_area {
                match (m.width, area_dbu2(m.area_um2, dbu_per_um)) {
                    (None, Some(a)) if routing => t.min_enclosed_area.push(a),
                    _ => skip("MINENCLOSEDAREA"),
                }
            }
            for e in &r.enclosure {
                if l.kind != LayerKind::Cut || e.except_extra_cut.is_some() || e.length.is_some() {
                    skip("ENCLOSURE");
                    continue;
                }
                t.enclosure.push(Enclosure {
                    side: e.side.map(|s| match s {
                        EnclosureSide::Above => Side::Above,
                        EnclosureSide::Below => Side::Below,
                    }),
                    overhang1: e.overhang1,
                    overhang2: e.overhang2,
                    width: e.width,
                });
            }
            if r.max_density_pct.is_some() || r.min_density_pct.is_some() {
                skip("MAXIMUMDENSITY or MINIMUMDENSITY");
            }
            t.adjacent_reach = adjacent_reach(&t);
            for name in lost {
                notes.push(Diagnostic::new(
                    RULE_NOT_CHECKED,
                    format!("layer `{}`: the rule `{name}` is not checked", l.name),
                ));
            }
            out.push(t);
        }
        // The `LAYER` tables relate two layers: both reach their largest spacing.
        for i in 0..out.len() {
            let Some(below) = out[i].cut_below else {
                continue;
            };
            let reach = largest(&out[i].cut_below_tables);
            out[below].cut_above = Some(i);
            for l in [i, below] {
                out[l].cut_pair_reach = out[l].cut_pair_reach.max(reach);
            }
        }
        // The line end enclosures and the keep-outs with `EOLWITHINCUT` read the cut layers
        // beside their layer.
        let kinds: Vec<LayerKind> = out.iter().map(|t| t.kind).collect();
        for i in 0..out.len() {
            let keepout_cuts = out[i]
                .eol_keepout
                .iter()
                .any(|k| k.clauses.within_cut.is_some());
            if out[i].eol_enclosure.is_empty() && !keepout_cuts {
                continue;
            }
            let beside = cuts_beside(&kinds, i);
            out[i].cuts_beside = beside;
            if out[i].eol_enclosure.is_empty() {
                continue;
            }
            let cut = beside
                .iter()
                .flatten()
                .map(|&c| {
                    let t = &out[c];
                    t.cut_classes
                        .iter()
                        .map(|k| k.width.max(k.length.unwrap_or(k.width)))
                        .fold(t.width, Dbu::max)
                })
                .max()
                .unwrap_or(0);
            let reach = reach(&out[i].eol_enclosure, i64::from(cut));
            out[i].eol_enclosure_reach = Dbu::try_from(reach).unwrap_or(Dbu::MAX);
        }
        (
            Tech {
                grid: grid.max(0),
                layers: out,
                unknown_enclosure: false,
                supply_nets: BTreeSet::new(),
                mask_unrecorded: BTreeSet::new(),
            },
            notes,
        )
    }

    /// The rules of layer `l`.
    ///
    /// # Panics
    /// When `l` is not a layer of the technology.
    #[must_use]
    pub fn layer(&self, l: usize) -> &LayerTech {
        &self.layers[l]
    }

    /// The number of masks the checks read on layer `l`: 1 for a layer with one mask and when
    /// masks are ignored.
    #[must_use]
    pub fn masks_of(&self, l: usize) -> u8 {
        self.layers.get(l).map_or(1, |t| t.masks)
    }

    /// The minimum width of a routing layer.
    #[must_use]
    pub fn min_width(&self, l: usize) -> Option<Dbu> {
        self.layers.get(l)?.min_width
    }

    /// The strictest minimum area of layer `l` in DBU squared: the largest of `AREA` and every
    /// `LEF58_AREA` rule, whatever its exceptions. A polygon of this area breaks no area rule,
    /// so the router patches to it; the checker asks [`LayerTech::required_area`].
    #[must_use]
    pub fn min_area(&self, l: usize) -> Option<i64> {
        let t = self.layers.get(l)?;
        t.area_rules.iter().map(|r| r.0).chain(t.min_area).max()
    }

    /// The minimum step rules of layer `l`.
    #[must_use]
    pub fn min_step(&self, l: usize) -> &[MinStep] {
        self.layers.get(l).map_or(&[], |t| t.min_step.as_slice())
    }

    /// The spacing the pair `q` needs on routing layer `l`: the largest of the classic rules
    /// ([`Tech::classic_spacing`], at the run length of `q`) and of every `LEF58_SPACINGTABLE`
    /// table that applies to the axis of `q`. 0 when the layer has no spacing rule.
    #[must_use]
    pub fn spacing(&self, l: usize, q: &SpacingPair) -> Required {
        let [w1, w2] = q.width;
        // The rows of a classic table do not decrease: the longest run gives the largest value.
        let run = q.run.unwrap_or(i64::MAX);
        let mut out = Required {
            euclid: self.classic_spacing(l, w1, w2, run, q.different),
            maxxy: 0,
        };
        if let Some(tables) = self.layers.get(l).and_then(|t| t.tables.as_ref()) {
            tables.apply(q, &mut out);
        }
        out
    }

    /// The part of [`Tech::spacing`] of the classic statements (`SPACING`, `RANGE` and the
    /// `SPACINGTABLE`): between widths `w1` and `w2` at the parallel run length `prl`, negative
    /// when the shapes do not overlap in either direction. The `RANGE` rules apply only when
    /// the owners are `different`. A router that reads them at a run length of its own reads
    /// the tables apart, by [`Tech::table_spacing`].
    #[must_use]
    pub fn classic_spacing(&self, l: usize, w1: i64, w2: i64, prl: i64, different: bool) -> i64 {
        let Some(t) = self.layers.get(l) else {
            return 0;
        };
        let mut req = i64::from(t.plain.unwrap_or(0));
        if let Some(p) = &t.prl {
            req = req.max(i64::from(p.find(w1.max(w2), prl)));
        }
        if different {
            for &(lo, hi, s) in &t.ranges {
                let inr = |w: i64| i64::from(lo) <= w && w <= i64::from(hi);
                if inr(w1) || inr(w2) {
                    req = req.max(i64::from(s));
                }
            }
        }
        req
    }

    /// The part of [`Tech::spacing`] that the `LEF58_SPACINGTABLE` tables of layer `l` ask for;
    /// `None` when the layer has none.
    #[must_use]
    pub fn table_spacing(&self, l: usize, q: &SpacingPair) -> Option<Required> {
        let tables = self.layers.get(l)?.tables.as_ref()?;
        let mut out = Required::default();
        tables.apply(q, &mut out);
        Some(out)
    }

    /// The largest metal spacing of routing layer `l`.
    #[must_use]
    pub fn max_spacing(&self, l: usize) -> Dbu {
        let Some(t) = self.layers.get(l) else {
            return 0;
        };
        let mut m = t.plain.unwrap_or(0);
        if let Some(p) = &t.prl {
            m = m.max(p.max());
        }
        for &(_, _, s) in &t.ranges {
            m = m.max(s);
        }
        m.max(t.tables.as_ref().map_or(0, |x| x.largest))
    }

    /// How far apart along x or y two shapes of layer `l` can be and still be too close:
    /// [`Tech::max_spacing`], or the longer window of a negative run length.
    #[must_use]
    pub fn reach(&self, l: usize) -> Dbu {
        self.max_spacing(l).max(self.maxxy_reach(l))
    }

    /// The largest magnitude of a negative run length of the tables of layer `l`; 0 for none.
    /// Two shapes apart along both axes by less than it may be in one window.
    #[must_use]
    pub fn maxxy_reach(&self, l: usize) -> Dbu {
        self.layers
            .get(l)
            .and_then(|t| t.tables.as_ref())
            .map_or(0, |x| x.maxxy_reach)
    }

    /// The negative run lengths at which [`Tech::table_spacing`] of layer `l` can change,
    /// ascending. A threshold must be exceeded: two run lengths below 0 with no threshold from
    /// the lower one up to below the higher one get the same answer.
    #[must_use]
    pub fn table_runs(&self, l: usize) -> &[Dbu] {
        self.layers
            .get(l)
            .and_then(|t| t.tables.as_ref())
            .map_or(&[], |x| x.runs.as_slice())
    }

    /// The end-of-line rules of layer `l`.
    #[must_use]
    pub fn eol(&self, l: usize) -> &[Eol] {
        self.layers.get(l).map_or(&[], |t| t.eol.as_slice())
    }

    /// The `LEF58_SPACING` end-of-line rules of layer `l`.
    #[must_use]
    pub fn lef58_eol(&self, l: usize) -> &[Eol] {
        self.layers.get(l).map_or(&[], |t| t.lef58_eol.as_slice())
    }

    /// The end-of-line keep-out rules of layer `l`.
    #[must_use]
    pub fn eol_keepout(&self, l: usize) -> &[EolKeepOut] {
        self.layers.get(l).map_or(&[], |t| t.eol_keepout.as_slice())
    }

    /// The cut spacing rules of cut layer `l` that apply between two cuts: of one owner
    /// (`same`) or of two. A rule without `SAMENET` applies to cuts of one owner only when the
    /// layer has no `SAMENET` rule.
    pub fn cut_spacing(&self, l: usize, same: bool) -> impl Iterator<Item = CutRule> + '_ {
        let rules = self.layers.get(l).map_or(&[][..], |t| t.cut.as_slice());
        let has_same = rules.iter().any(|r| r.same_net);
        rules.iter().copied().filter(move |r| {
            if same {
                r.same_net || !has_same
            } else {
                !r.same_net
            }
        })
    }

    /// The enclosure rules of cut layer `l` for a side.
    pub fn enclosure(&self, l: usize, side: Side) -> impl Iterator<Item = Enclosure> + '_ {
        self.layers
            .get(l)
            .map_or(&[][..], |t| t.enclosure.as_slice())
            .iter()
            .copied()
            .filter(move |e| e.side.is_none_or(|s| s == side))
    }

    /// True when metal rectangle `metal` encloses cut `cut` of cut layer `l` on `side` as the
    /// rules ask: the rules with `WIDTH` at most the width of `metal` when there are any, else
    /// the rules without `WIDTH`; one of them must hold. True when the side has no rule.
    #[must_use]
    pub fn enclosed(&self, l: usize, side: Side, cut: Rect, metal: Rect) -> bool {
        let w = metal.width().min(metal.height());
        let wide: Vec<Enclosure> = self
            .enclosure(l, side)
            .filter(|e| e.width.is_some_and(|x| i64::from(x) <= w))
            .collect();
        let set: Vec<Enclosure> = if wide.is_empty() {
            self.enclosure(l, side)
                .filter(|e| e.width.is_none())
                .collect()
        } else {
            wide
        };
        set.is_empty() || set.iter().any(|e| e.holds(cut, metal))
    }

    /// The smallest bin side of the region index per layer: the halo of the layer.
    #[must_use]
    pub fn bin_floors(&self) -> Vec<i64> {
        (0..self.layers.len())
            .map(|l| i64::from(self.halo(l)).max(1))
            .collect()
    }

    /// The largest distance at which a rule of layer `l` relates two shapes: the halo a
    /// window needs around it.
    #[must_use]
    pub fn halo(&self, l: usize) -> Dbu {
        let Some(t) = self.layers.get(l) else {
            return 0;
        };
        let mut h = self.reach(l);
        for e in t.eol.iter().chain(&t.lef58_eol) {
            let par = e.parallel.map_or(0, |(s, w, _)| s.max(w));
            let near = e
                .space
                .max(e.wrong_dir_space.unwrap_or(0))
                .max(e.end_prl.map_or(0, |x| x.0))
                .max(e.end_to_end.map_or(0, |x| x.space));
            let beside = e.within.max(
                e.end_to_end
                    .and_then(|x| x.extension)
                    .unwrap_or(0)
                    .saturating_mul(2),
            );
            h = h.max(near.saturating_add(beside).max(par.saturating_add(beside)));
        }
        for e in &t.eol_keepout {
            h = h.max(eol_keepout::reach(e, &t.line_end_gaps));
        }
        for c in &t.corner_spacing {
            h = h.max(c.rows.last().map_or(0, |x| x.spacing));
        }
        for m in &t.minimum_cut {
            h = h.max(m.length.map_or(0, |x| x.1));
        }
        h = h
            .max(largest(&t.cut_tables))
            .max(t.cut_pair_reach)
            .max(t.adjacent_reach);
        for c in &t.cut {
            h = h.max(c.min);
        }
        h.max(t.eol_enclosure_reach)
    }

    /// The distance from the owning point of a violation of an edge rule (end of line, keep-out,
    /// corner spacing: the lower left corner of its marker) to the edge the rule is judged at,
    /// on layer `l`; 0 when the layer has no edge rule. A window looks at the edges that come
    /// this close to it.
    #[must_use]
    pub fn edge_reach(&self, l: usize) -> Dbu {
        let Some(t) = self.layers.get(l) else {
            return 0;
        };
        let mut h = 0;
        for e in t.eol.iter().chain(&t.lef58_eol) {
            let near = e
                .space
                .max(e.wrong_dir_space.unwrap_or(0))
                .max(e.end_prl.map_or(0, |x| x.0))
                .max(e.end_to_end.map_or(0, |x| x.space));
            let beside = e.within.max(
                e.end_to_end
                    .and_then(|x| x.extension)
                    .unwrap_or(0)
                    .saturating_mul(2),
            );
            h = h.max(near.max(beside).saturating_add(e.width));
        }
        for e in &t.eol_keepout {
            h = h.max(eol_keepout::extent(e).saturating_add(e.eol_width));
        }
        for c in &t.corner_spacing {
            h = h.max(c.rows.last().map_or(0, |x| x.spacing));
        }
        h
    }

    /// How far from an edited shape on layer `l` the owning point of a violation that the edit
    /// creates or removes can lie: the halo, and for an end-of-line rule the length of the line
    /// end (shorter than `width`) on top of the distance to its parallel edge, which lies beyond
    /// the far end. The incremental check of the repair checks the windows within this distance
    /// of what an edit changed; `halo` is the distance of a window query and stays as it is.
    #[must_use]
    pub fn edit_reach(&self, l: usize) -> Dbu {
        let Some(t) = self.layers.get(l) else {
            return 0;
        };
        let mut h = self.halo(l);
        for e in t.eol.iter().chain(&t.lef58_eol) {
            let par = e.parallel.map_or(0, |(s, w, _)| s.max(w));
            let near = e
                .space
                .max(e.wrong_dir_space.unwrap_or(0))
                .max(e.end_prl.map_or(0, |x| x.0))
                .max(e.end_to_end.map_or(0, |x| x.space));
            let beside = e.within.max(
                e.end_to_end
                    .and_then(|x| x.extension)
                    .unwrap_or(0)
                    .saturating_mul(2),
            );
            // The facing shape can lie `beside` along the line end and the parallel edge on the
            // other side of it, beyond its far end: both distances add to the line end.
            h = h.max(near.saturating_add(par.max(beside)).saturating_add(e.width));
            h = h.max(par.saturating_add(beside).saturating_add(e.width));
        }
        for e in &t.eol_keepout {
            h = h.max(eol_keepout::extent(e).saturating_add(e.eol_width));
        }
        h
    }

    /// The largest [`Tech::edit_reach`] of any layer.
    #[must_use]
    pub fn max_edit_reach(&self) -> Dbu {
        (0..self.layers.len())
            .map(|l| self.edit_reach(l))
            .max()
            .unwrap_or(0)
    }

    /// The largest halo of any layer.
    #[must_use]
    pub fn max_halo(&self) -> Dbu {
        (0..self.layers.len())
            .map(|l| self.halo(l))
            .max()
            .unwrap_or(0)
    }

    /// The routing layers below and above cut layer `l` (the nearest non-cut layers in layer
    /// order).
    #[must_use]
    pub fn cut_neighbours(&self, l: usize) -> (Option<usize>, Option<usize>) {
        let below = (0..l)
            .rev()
            .find(|&i| self.layers[i].kind == LayerKind::Routing);
        let above = (l + 1..self.layers.len()).find(|&i| self.layers[i].kind == LayerKind::Routing);
        (below, above)
    }
}
