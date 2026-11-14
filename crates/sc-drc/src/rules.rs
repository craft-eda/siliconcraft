//! The rules of a technology in the form the checks and the router read, and the rule queries
//! (extension point E7 of the routing design): one implementation of every rule value.
//!
//! [`Tech::new`] compiles the stored layer rules of the library (`LayerRules`, LEF/DEF 6.0
//! chapters 2 and 5) into one [`LayerTech`] per library layer. A stored rule the checks do not
//! check gives one note `DRC0101` naming the layer and the statement; it is never dropped
//! quietly. A new rule source (the `LEF58_*` properties) adds a field to [`LayerTech`], fills it
//! here and adds its check in `check.rs`; the router and the checker read the same field.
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
//! - `AREA`, `MINENCLOSEDAREA`, `MINSTEP l [MAXEDGES n]` (p318, p323, p325).
//! - The `LEF58_*` property rules (LEF/DEF 5.8): their types live in the library and the clauses
//!   the checker reads are listed in `Tech::new`; another clause gives the note.

use sc_api::diag::Diagnostic;
use sc_core::geom::{Dbu, Rect};
use sc_db::library::{
    CornerKind, CornerSpacing, CutClass, CutEnclosure, CutEnclosureKind, CutSameKind, CutSpacing,
    CutSpacingTable, Direction, EnclosureSide, EolKeepOut, EolLength, Layer, LayerKind, LayerRules,
    MinimumCut, RangeThen, RightWayOnGridOnly, SpacingRule, SpacingTable, area_dbu2,
};

use crate::codes::RULE_NOT_CHECKED;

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
    /// Its default wire width (LEF `WIDTH` of a routing layer, the cut size of a cut layer).
    pub width: Dbu,
    /// `WIDTH` (routing layer) or `MINWIDTH`, the larger: the minimum width.
    pub min_width: Option<Dbu>,
    /// `AREA` in DBU squared, rounded to the nearest unit.
    pub min_area: Option<i64>,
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
    /// True for a horizontal preferred direction.
    pub horizontal: bool,
    /// The `LEF58_SPACING` end-of-line rules this checker checks.
    pub lef58_eol: Vec<Eol>,
    /// The `LEF58_EOLKEEPOUT` rules.
    pub eol_keepout: Vec<EolKeepOut>,
    /// The `LEF58_CORNERSPACING` rules, the convex ones.
    pub corner_spacing: Vec<CornerSpacing>,
    /// `LEF58_RECTONLY`.
    pub rect_only: bool,
    /// `LEF58_RIGHTWAYONGRIDONLY` without `CHECKMASK`: wires in the preferred direction lie
    /// on a track of the layer.
    pub right_way_on_grid: Option<RightWayOnGridOnly>,
    /// The layer has a rule for wires against its direction that this checker does not
    /// check: a `LEF58_WIDTHTABLE` with `WRONGDIRECTION` or a `LEF58_SPACING` with
    /// `WRONGDIRECTION`.
    pub wrong_direction_rules: bool,
    /// The `MINIMUMCUT` rules.
    pub minimum_cut: Vec<MinimumCut>,
    /// The `LEF58_CUTCLASS` classes.
    pub cut_classes: Vec<CutClass>,
    /// The `LEF58_SPACINGTABLE` tables this checker checks.
    pub cut_tables: Vec<CutSpacingTable>,
    /// The `LEF58_ENCLOSURE` rules this checker checks.
    pub cut_enclosure: Vec<CutEnclosure>,
}

/// The rules of a technology.
#[derive(Clone, Debug, PartialEq)]
pub struct Tech {
    /// The manufacturing grid in DBU; 0 or 1 for none.
    pub grid: Dbu,
    /// One entry per library layer, in layer order.
    pub layers: Vec<LayerTech>,
}

impl Tech {
    /// Compiles the rules of `layers` (the library layers) from `rules` (one entry per layer,
    /// or none) with `dbu_per_um` DBU per micron and the manufacturing grid `grid`. Returns
    /// the notes `DRC0101` for the stored rules that are not checked, in layer order.
    #[must_use]
    #[allow(
        clippy::too_many_lines,
        reason = "one arm per stored rule, in the order of the rule model"
    )]
    pub fn new(
        layers: &[Layer],
        rules: &[LayerRules],
        dbu_per_um: u32,
        grid: Dbu,
    ) -> (Tech, Vec<Diagnostic>) {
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
            let mut t = LayerTech {
                name: l.name.clone(),
                kind: l.kind,
                width: l.width,
                min_width: None,
                min_area: r.area_um2.and_then(|a| area_dbu2(a, dbu_per_um)),
                prl: None,
                plain: None,
                ranges: Vec::new(),
                eol: Vec::new(),
                min_step: Vec::new(),
                min_enclosed_area: Vec::new(),
                cut: Vec::new(),
                enclosure: Vec::new(),
                horizontal: l.direction == Some(Direction::Horizontal),
                lef58_eol: Vec::new(),
                eol_keepout: r.eol_keepout.clone(),
                corner_spacing: Vec::new(),
                rect_only: routing && r.rect_only.is_some(),
                right_way_on_grid: r.right_way_on_grid_only.filter(|_| routing),
                wrong_direction_rules: routing
                    && (r.wrong_direction_spacing
                        || r.width_tables.iter().any(|w| w.wrong_direction)),
                minimum_cut: r.minimum_cut.clone(),
                cut_classes: r.cut_classes.clone(),
                cut_tables: Vec::new(),
                cut_enclosure: Vec::new(),
            };
            for e in &r.eol_spacing {
                let par = e.parallel_edge.as_ref();
                let plain_par = par.is_none_or(|p| {
                    !p.subtract_eol_width
                        && p.prl.is_none()
                        && p.min_length.is_none()
                        && !p.same_metal
                        && !p.non_eol_corner_only
                        && !p.parallel_same_mask
                });
                let plain_end = e.end_to_end.as_ref().is_none_or(|t| {
                    t.cut_space.is_none()
                        && t.other_end_width.is_none()
                        && t.extension.as_ref().is_none_or(|x| x.1.is_none())
                });
                if e.exact_width
                    || e.opposite_width.is_some()
                    || e.wrong_dir_within.is_some()
                    || e.same_mask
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
                });
            }
            for c in &r.corner_spacing {
                let plain = match &c.corner {
                    CornerKind::Convex { same_mask, .. } => !*same_mask,
                    CornerKind::Concave { .. } => false,
                };
                if plain && c.except_same.is_none() {
                    t.corner_spacing.push(c.clone());
                } else {
                    skip("LEF58_CORNERSPACING clause");
                }
            }
            for c in &r.cut_spacing_tables {
                if c.layer.is_some()
                    || c.center_and_edge.is_some()
                    || c.same == Some(CutSameKind::Via)
                {
                    skip("LEF58_SPACINGTABLE clause");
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
            if !r.width_tables.is_empty() {
                skip("LEF58_WIDTHTABLE");
            }
            if r.right_way_on_grid_only.is_some_and(|g| g.check_mask) && routing {
                skip("LEF58_RIGHTWAYONGRIDONLY CHECKMASK (the mask part)");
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
                let steps = matches!(m.kind, None | Some(sc_db::library::MinStepKind::Step));
                if steps && m.length_sum.is_none() && routing {
                    t.min_step.push(MinStep {
                        length: m.length,
                        max_edges: m.max_edges,
                    });
                } else {
                    skip("MINSTEP");
                }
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
            for name in lost {
                notes.push(Diagnostic::new(
                    RULE_NOT_CHECKED,
                    format!("layer `{}`: the rule `{name}` is not checked", l.name),
                ));
            }
            out.push(t);
        }
        (
            Tech {
                grid: grid.max(0),
                layers: out,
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

    /// The minimum width of a routing layer.
    #[must_use]
    pub fn min_width(&self, l: usize) -> Option<Dbu> {
        self.layers.get(l)?.min_width
    }

    /// The minimum area of layer `l` in DBU squared.
    #[must_use]
    pub fn min_area(&self, l: usize) -> Option<i64> {
        self.layers.get(l)?.min_area
    }

    /// The minimum step rules of layer `l`.
    #[must_use]
    pub fn min_step(&self, l: usize) -> &[MinStep] {
        self.layers.get(l).map_or(&[], |t| t.min_step.as_slice())
    }

    /// The required spacing between metal of widths `w1` and `w2` with parallel run length
    /// `prl` (negative when the shapes do not overlap in either direction) on routing layer
    /// `l`; `different` when the shapes have different owners (the `RANGE` rules apply only
    /// then). 0 when the layer has no spacing rule.
    #[must_use]
    pub fn spacing(&self, l: usize, w1: i64, w2: i64, prl: i64, different: bool) -> i64 {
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
        m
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

    /// The corner spacing rules of layer `l`.
    #[must_use]
    pub fn corner_spacing(&self, l: usize) -> &[CornerSpacing] {
        self.layers
            .get(l)
            .map_or(&[], |t| t.corner_spacing.as_slice())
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
        let mut h = self.max_spacing(l);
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
            h = h.max(e.forward).max(e.backward).max(e.side);
        }
        for c in &t.corner_spacing {
            h = h.max(c.rows.last().map_or(0, |x| x.spacing));
        }
        for m in &t.minimum_cut {
            h = h.max(m.length.map_or(0, |x| x.1));
        }
        for c in &t.cut_tables {
            h = h.max(c.default.unwrap_or(0));
            for e in &c.entries {
                h = h.max(e.spacing1.unwrap_or(0)).max(e.spacing2.unwrap_or(0));
            }
        }
        for c in &t.cut {
            h = h.max(c.min);
        }
        h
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
