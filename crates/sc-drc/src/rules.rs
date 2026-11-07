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

use sc_api::diag::Diagnostic;
use sc_core::geom::{Dbu, Rect};
use sc_db::library::{
    CutSpacing, EnclosureSide, Layer, LayerKind, LayerRules, RangeThen, SpacingRule, SpacingTable,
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
#[derive(Clone, Debug, PartialEq, Eq)]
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
}

/// The rules of a technology.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tech {
    /// The manufacturing grid in DBU; 0 or 1 for none.
    pub grid: Dbu,
    /// One entry per library layer, in layer order.
    pub layers: Vec<LayerTech>,
}

/// `v` square microns in DBU squared, rounded to the nearest unit.
#[allow(
    clippy::cast_possible_truncation,
    reason = "areas of a layout fit 63 bits after the finite check"
)]
fn area_dbu(v: f64, dbu_per_um: u32) -> Option<i64> {
    let d = f64::from(dbu_per_um);
    let a = (v * d * d).round();
    (0.0..9.0e18).contains(&a).then_some(a as i64)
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
                min_area: r.area_um2.and_then(|a| area_dbu(a, dbu_per_um)),
                prl: None,
                plain: None,
                ranges: Vec::new(),
                eol: Vec::new(),
                min_step: Vec::new(),
                min_enclosed_area: Vec::new(),
                cut: Vec::new(),
                enclosure: Vec::new(),
            };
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
                if m.kind.is_none() && m.length_sum.is_none() && routing {
                    t.min_step.push(MinStep {
                        length: m.length,
                        max_edges: m.max_edges,
                    });
                } else {
                    skip("MINSTEP");
                }
            }
            for m in &r.min_enclosed_area {
                match (m.width, area_dbu(m.area_um2, dbu_per_um)) {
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

    /// The largest distance at which a rule of layer `l` relates two shapes: the halo a
    /// window needs around it.
    #[must_use]
    pub fn halo(&self, l: usize) -> Dbu {
        let Some(t) = self.layers.get(l) else {
            return 0;
        };
        let mut h = self.max_spacing(l);
        for e in &t.eol {
            let par = e.parallel.map_or(0, |(s, w, _)| s.max(w));
            h = h.max(
                e.space
                    .saturating_add(e.within)
                    .max(par.saturating_add(e.space)),
            );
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
