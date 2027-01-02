//! Vias, via rules and the routing rules of each layer, from the technology LEF (LEF/DEF 6.0
//! Language Reference, chapters 1, 2 and 5).
//!
//! The rule types are generic over the length type `L` and the layer reference `N`: the LEF
//! reader keeps microns and layer names (`f64`, `String`), the compiled library DBU and layer
//! IDs (the defaults). Areas are `f64` square microns in both. The router does not honour every
//! rule; the ones it does not stay data here.

use craft_core::geom::{Dbu, Point, Rect};
use craft_core::id::LayerId;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use craft_api::diag::Diagnostic;

use super::model::{Direction, LayerKind, Library, Shape};
use super::rules::{
    AdjacentCuts, AntennaRules, AreaRule, CornerSpacing, CutClass, CutEnclosure, CutSpacingTable,
    EolEnclosure, EolKeepOut, EolSpacing, LineEndGap, MinSize, MinimumCut, NonDefaultRule, Pitch,
    RectOnly, RightWayOnGridOnly, RoutingSpacingTable, RoutingTableKind, WidthTable,
};

/// The routing data of a technology.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq, Default)]
pub struct RouteRules {
    /// The vias of the technology LEF (`VIA`), in file order.
    pub vias: Vec<ViaDef>,
    /// The via rules (`VIARULE`, with or without `GENERATE`), in file order.
    pub via_rules: Vec<ViaRule>,
    /// The rules of each layer, one entry per library layer in layer order. Empty for a
    /// library without a technology LEF.
    pub layers: Vec<LayerRules>,
    /// The non-default rules (`NONDEFAULTRULE`), in file order.
    pub non_default_rules: Vec<NonDefaultRule>,
}

/// A via definition: shapes on a bottom layer, a cut layer and a top layer.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq)]
pub struct ViaDef {
    /// The via name.
    pub name: String,
    /// `DEFAULT`: a via for default routing between its layers.
    pub default: bool,
    /// The lower routing or masterslice layer.
    pub bottom: LayerId,
    /// The cut layer.
    pub cut: LayerId,
    /// The upper routing or masterslice layer.
    pub top: LayerId,
    /// The rectangles, relative to the via origin, on the three layers. A via made from
    /// parameters holds the rectangles they give; a patterned or odd-sized cut array that has
    /// no exact rectangles holds none.
    pub shapes: Vec<Shape>,
    /// The resistance of the via in kOhm: the via `RESISTANCE`, else the cut layer resistance
    /// per cut divided by the number of cuts. `None` when neither is known.
    pub r_kohm: Option<f64>,
    /// The parameters of a via made by a `VIARULE GENERATE` rule.
    pub generated: Option<ViaParams>,
}

/// The parameters of a generated via (LEF/DEF 6.0 p88, Via; DEF `VIAS` with `+ VIARULE`). Values
/// the file leaves out hold their published defaults: one row and one column, a zero origin and
/// zero offsets.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq, Eq)]
pub struct ViaParams {
    /// The name of the `VIARULE GENERATE` rule.
    pub rule: String,
    /// The width and height of a cut.
    pub cut_size: Point,
    /// The x and y spacing between cut edges.
    pub cut_spacing: Point,
    /// The x and y enclosure of the cut array by the bottom layer.
    pub enc_bottom: Point,
    /// The x and y enclosure of the cut array by the top layer.
    pub enc_top: Point,
    /// The number of cut rows.
    pub rows: u32,
    /// The number of cut columns.
    pub cols: u32,
    /// The offset of all shapes.
    pub origin: Point,
    /// The extra offset of the bottom layer shape.
    pub offset_bottom: Point,
    /// The extra offset of the top layer shape.
    pub offset_top: Point,
    /// The cut pattern, as written, when some cuts are missing.
    pub pattern: Option<String>,
}

/// The ways the two routing layers of a generate rule take their `ENCLOSURE` pairs, as the x and
/// y enclosure of (bottom, top). The direction of a pair is free for each layer (LEF/DEF
/// reference, `VIARULE GENERATE`), so there are four, in the order (as written, as written),
/// (as written, turned), (turned, as written), (turned, turned). Turned swaps x and y.
#[must_use]
pub fn enclosure_choices(bottom: (Dbu, Dbu), top: (Dbu, Dbu)) -> [(Point, Point); 4] {
    let both = |e: (Dbu, Dbu)| [Point { x: e.0, y: e.1 }, Point { x: e.1, y: e.0 }];
    let (b, t) = (both(bottom), both(top));
    [(b[0], t[0]), (b[0], t[1]), (b[1], t[0]), (b[1], t[1])]
}

/// `v` square microns (an `AREA` of a layer) in DBU squared at `dbu_per_um` DBU per micron,
/// rounded to the nearest unit; `None` when it is not a finite area of a layout.
#[must_use]
#[allow(
    clippy::cast_possible_truncation,
    reason = "areas of a layout fit 63 bits after the range check"
)]
pub fn area_dbu2(v: f64, dbu_per_um: u32) -> Option<i64> {
    let d = f64::from(dbu_per_um);
    let a = (v * d * d).round();
    (0.0..9.0e18).contains(&a).then_some(a as i64)
}

/// The most cuts [`ViaParams::shapes`] makes.
pub const MAX_VIA_CUTS: u64 = 1 << 16;

impl ViaParams {
    /// The rectangles of the via: the bottom metal, the top metal and the cuts row by row from
    /// the bottom left. The cut array is centred on the origin before the offsets apply.
    ///
    /// Returns `None` for a via with a cut pattern, a cut array of an odd width or height (its
    /// centre is half a DBU off the grid), more than [`MAX_VIA_CUTS`] cuts, or a size that
    /// overflows.
    #[must_use]
    pub fn shapes(&self, bottom: LayerId, cut: LayerId, top: LayerId) -> Option<Vec<Shape>> {
        if self.pattern.is_some() || self.rows == 0 || self.cols == 0 {
            return None;
        }
        if u64::from(self.rows) * u64::from(self.cols) > MAX_VIA_CUTS {
            return None;
        }
        let span = |n: u32, size: Dbu, space: Dbu| -> Option<i64> {
            let n = i64::from(n);
            Some(n * i64::from(size) + (n - 1) * i64::from(space))
        };
        let width = span(self.cols, self.cut_size.x, self.cut_spacing.x)?;
        let height = span(self.rows, self.cut_size.y, self.cut_spacing.y)?;
        if width % 2 != 0 || height % 2 != 0 || width < 0 || height < 0 {
            return None;
        }
        let d = |v: i64| Dbu::try_from(v).ok();
        let (hw, hh) = (width / 2, height / 2);
        let (ox, oy) = (i64::from(self.origin.x), i64::from(self.origin.y));
        let metal = |enc: Point, off: Point, layer: LayerId| -> Option<Shape> {
            let (ex, ey) = (i64::from(enc.x), i64::from(enc.y));
            let (fx, fy) = (ox + i64::from(off.x), oy + i64::from(off.y));
            Some(Shape {
                mask: None,
                layer,
                rect: Rect {
                    lo: Point {
                        x: d(-hw - ex + fx)?,
                        y: d(-hh - ey + fy)?,
                    },
                    hi: Point {
                        x: d(hw + ex + fx)?,
                        y: d(hh + ey + fy)?,
                    },
                },
            })
        };
        let mut out = vec![
            metal(self.enc_bottom, self.offset_bottom, bottom)?,
            metal(self.enc_top, self.offset_top, top)?,
        ];
        let (cx, cy) = (i64::from(self.cut_size.x), i64::from(self.cut_size.y));
        let (sx, sy) = (i64::from(self.cut_spacing.x), i64::from(self.cut_spacing.y));
        for r in 0..i64::from(self.rows) {
            for c in 0..i64::from(self.cols) {
                let x = -hw + c * (cx + sx) + ox;
                let y = -hh + r * (cy + sy) + oy;
                out.push(Shape {
                    mask: None,
                    layer: cut,
                    rect: Rect {
                        lo: Point { x: d(x)?, y: d(y)? },
                        hi: Point {
                            x: d(x + cx)?,
                            y: d(y + cy)?,
                        },
                    },
                });
            }
        }
        Some(out)
    }
}

/// A via rule (LEF/DEF 6.0 p99, Via Rule; p101, Via Rule Generate).
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq)]
pub struct ViaRule {
    /// The rule name.
    pub name: String,
    /// `GENERATE`: a formula for via arrays rather than a list of vias.
    pub generate: bool,
    /// `DEFAULT` of a generate rule: usable for default routing.
    pub default: bool,
    /// The layers of the rule, in file order: two routing layers, and for a generate rule
    /// the cut layer.
    pub layers: Vec<ViaRuleLayer>,
    /// The vias a rule without `GENERATE` lists, as indexes into [`RouteRules::vias`].
    pub vias: Vec<u32>,
}

/// One layer of a via rule.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq)]
pub struct ViaRuleLayer {
    /// The layer.
    pub layer: LayerId,
    /// `DIRECTION` of the wire (rules without `GENERATE`).
    pub direction: Option<Direction>,
    /// `WIDTH minWidth TO maxWidth`.
    pub width: Option<(Dbu, Dbu)>,
    /// `ENCLOSURE overhang1 overhang2` of a routing layer of a generate rule.
    pub enclosure: Option<(Dbu, Dbu)>,
    /// `RECT` of the cut layer of a generate rule: the lower left cut.
    pub rect: Option<Rect>,
    /// `SPACING x BY y` of the cut layer: centre-to-centre cut spacing.
    pub spacing: Option<Point>,
    /// `RESISTANCE` per cut in kOhm.
    pub r_kohm: Option<f64>,
}

/// The routing rules of one layer (LEF/DEF 6.0 chapters 2 and 5). A rule the file does not
/// give is `None` or empty.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq)]
pub struct LayerRules<L = Dbu, N = LayerId> {
    /// `MANUFACTURINGGRID` of the layer.
    pub grid: Option<L>,
    /// `MINWIDTH`.
    pub min_width: Option<L>,
    /// `MAXWIDTH`.
    pub max_width: Option<L>,
    /// `AREA`: the minimum metal area in square microns.
    pub area_um2: Option<f64>,
    /// The `LEF58_AREA` rules, in file order. They hold beside `AREA`.
    pub area_rules: Vec<AreaRule<L>>,
    /// The `LEF58_ENCLOSUREWITHEOL` rules of a routing layer, in file order.
    pub eol_enclosures: Vec<EolEnclosure<L>>,
    /// `THICKNESS` of the layer in microns (a side wall area is the perimeter times it).
    pub thickness_um: Option<f64>,
    /// The `SPACING` statements, in file order.
    pub spacing: Vec<Spacing<L, N>>,
    /// The `SPACINGTABLE` statements, in file order.
    pub spacing_tables: Vec<SpacingTable<L>>,
    /// The routing layer `LEF58_SPACINGTABLE` tables, in file order. The classic
    /// `SPACINGTABLE` statements are in `spacing_tables`.
    pub routing_spacing_tables: Vec<RoutingSpacingTable<L>>,
    /// The `MINSTEP` statements, in file order.
    pub min_step: Vec<MinStep<L>>,
    /// The `MINENCLOSEDAREA` statements, in file order.
    pub min_enclosed_area: Vec<MinEnclosedArea<L>>,
    /// The `ENCLOSURE` statements of a cut layer, in file order.
    pub enclosure: Vec<Enclosure<L>>,
    /// `MAXIMUMDENSITY` in percent.
    pub max_density_pct: Option<f64>,
    /// `MINIMUMDENSITY` in percent.
    pub min_density_pct: Option<f64>,
    /// `DENSITYCHECKWINDOW`: length and width.
    pub density_window: Option<(L, L)>,
    /// `DENSITYCHECKSTEP`.
    pub density_step: Option<L>,
    /// The `MINSIZE` pairs, in file order.
    pub min_size: Vec<MinSize<L>>,
    /// The `MINIMUMCUT` statements, in file order.
    pub minimum_cut: Vec<MinimumCut<L>>,
    /// The antenna rules, one entry per oxide model in order of first use.
    pub antenna: Vec<AntennaRules>,
    /// `LEF58_TYPE`: the type keyword, such as `NWELL`.
    pub lef58_type: Option<String>,
    /// The `LEF58_SPACING` end-of-line rules, in file order.
    pub eol_spacing: Vec<EolSpacing<L>>,
    /// The `LEF58_EOLKEEPOUT` rules, in file order.
    pub eol_keepout: Vec<EolKeepOut<L>>,
    /// The `LEF58_LINEENDGAP` conditions, in file order.
    pub line_end_gaps: Vec<LineEndGap<L>>,
    /// The `LEF58_CORNERSPACING` rules, in file order.
    pub corner_spacing: Vec<CornerSpacing<L>>,
    /// The `LEF58_WIDTHTABLE` rules, in file order.
    pub width_tables: Vec<WidthTable<L>>,
    /// `LEF58_PITCH`.
    pub pitch: Option<Pitch<L>>,
    /// `LEF58_RIGHTWAYONGRIDONLY`.
    pub right_way_on_grid_only: Option<RightWayOnGridOnly>,
    /// `LEF58_RECTONLY`.
    pub rect_only: Option<RectOnly>,
    /// A `LEF58_SPACING` clause with `WRONGDIRECTION` was in the file. The rule itself is
    /// lost (note `LEF0003`); the flag tells a router that wires against the direction of
    /// the layer that the layer has such a rule.
    #[serde(default)]
    pub wrong_direction_spacing: bool,
    /// The `LEF58_CUTCLASS` classes of a cut layer, in file order. Rules name a class by its
    /// index here.
    pub cut_classes: Vec<CutClass<L>>,
    /// The `LEF58_SPACINGTABLE` cut class tables of a cut layer, in file order.
    pub cut_spacing_tables: Vec<CutSpacingTable<L, N>>,
    /// The `LEF58_ENCLOSURE` rules of a cut layer, in file order.
    pub cut_enclosure: Vec<CutEnclosure<L>>,
    /// The `LEF58_SPACING ... ADJACENTCUTS` rules of a cut layer, in file order.
    #[serde(default)]
    pub adjacent_cuts: Vec<AdjacentCuts<L>>,
}

impl<L, N> Default for LayerRules<L, N> {
    fn default() -> Self {
        Self {
            grid: None,
            min_width: None,
            max_width: None,
            area_um2: None,
            area_rules: Vec::new(),
            eol_enclosures: Vec::new(),
            thickness_um: None,
            spacing: Vec::new(),
            spacing_tables: Vec::new(),
            routing_spacing_tables: Vec::new(),
            min_step: Vec::new(),
            min_enclosed_area: Vec::new(),
            enclosure: Vec::new(),
            max_density_pct: None,
            min_density_pct: None,
            density_window: None,
            density_step: None,
            min_size: Vec::new(),
            minimum_cut: Vec::new(),
            antenna: Vec::new(),
            lef58_type: None,
            eol_spacing: Vec::new(),
            eol_keepout: Vec::new(),
            line_end_gaps: Vec::new(),
            corner_spacing: Vec::new(),
            width_tables: Vec::new(),
            pitch: None,
            right_way_on_grid_only: None,
            rect_only: None,
            wrong_direction_spacing: false,
            cut_classes: Vec::new(),
            cut_spacing_tables: Vec::new(),
            cut_enclosure: Vec::new(),
            adjacent_cuts: Vec::new(),
        }
    }
}

/// A `SPACING` statement.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq)]
pub struct Spacing<L = Dbu, N = LayerId> {
    /// The minimum spacing.
    pub min: L,
    /// Where it applies.
    pub rule: SpacingRule<L, N>,
}

/// The clauses of a `SPACING` statement (routing layer: LEF/DEF 6.0 p332 and 5.8 p318; cut
/// layer: 6.0 p108).
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq)]
pub enum SpacingRule<L = Dbu, N = LayerId> {
    /// No clause: between any two shapes.
    Plain,
    /// `RANGE minWidth maxWidth` and what follows it.
    Range {
        /// The lower bound of the wire width.
        lo: L,
        /// The upper bound of the wire width.
        hi: L,
        /// The clause after the range.
        then: RangeThen<L>,
    },
    /// `LENGTHTHRESHOLD maxLength [RANGE minWidth maxWidth]` (LEF 5.8).
    LengthThreshold {
        /// The parallel run length below which the spacing applies.
        max_length: L,
        /// The width range.
        range: Option<(L, L)>,
    },
    /// `ENDOFLINE eolWidth WITHIN eolWithin [PARALLELEDGE ...]`.
    EndOfLine {
        /// The end-of-line width.
        width: L,
        /// The distance beyond the line end.
        within: L,
        /// The `PARALLELEDGE` clause.
        parallel: Option<ParallelEdge<L>>,
    },
    /// `SAMENET [PGONLY]`.
    SameNet {
        /// `PGONLY`.
        pg_only: bool,
    },
    /// `NOTCHLENGTH minNotchLength`.
    NotchLength(L),
    /// `ENDOFNOTCHWIDTH w NOTCHSPACING s NOTCHLENGTH l`.
    EndOfNotch {
        /// The end-of-notch width.
        width: L,
        /// The notch spacing.
        spacing: L,
        /// The notch length.
        length: L,
    },
    /// A cut layer spacing.
    Cut {
        /// `CENTERTOCENTER`.
        center_to_center: bool,
        /// `SAMENET`.
        same_net: bool,
        /// The clause after them.
        kind: CutSpacing<L, N>,
    },
}

/// The clause after `RANGE minWidth maxWidth`.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq)]
pub enum RangeThen<L = Dbu> {
    /// Nothing.
    None,
    /// `USELENGTHTHRESHOLD` (LEF 5.8).
    UseLengthThreshold,
    /// `INFLUENCE value [RANGE stubMinWidth stubMaxWidth]`.
    Influence {
        /// The influence distance.
        value: L,
        /// The stub width range.
        stub: Option<(L, L)>,
    },
    /// A second `RANGE minWidth maxWidth`.
    Range(L, L),
}

/// `PARALLELEDGE parSpace WITHIN parWithin [TWOEDGES]`.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq)]
pub struct ParallelEdge<L = Dbu> {
    /// The parallel edge spacing.
    pub space: L,
    /// The parallel edge distance.
    pub within: L,
    /// `TWOEDGES`.
    pub two_edges: bool,
}

/// The kind of a cut layer spacing.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq)]
pub enum CutSpacing<L = Dbu, N = LayerId> {
    /// No further clause.
    Plain,
    /// `LAYER secondLayerName [STACK]`.
    Layer {
        /// The second layer.
        layer: N,
        /// `STACK`.
        stack: bool,
    },
    /// `ADJACENTCUTS {2|3|4} WITHIN cutWithin [EXCEPTSAMEPGNET]`.
    AdjacentCuts {
        /// The number of adjacent cuts.
        cuts: u8,
        /// The distance.
        within: L,
        /// `EXCEPTSAMEPGNET`.
        except_same_pg: bool,
    },
    /// `PARALLELOVERLAP`.
    ParallelOverlap,
    /// `AREA cutArea` in square microns.
    Area(f64),
}

/// A `SPACINGTABLE` statement.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq)]
pub enum SpacingTable<L = Dbu> {
    /// `PARALLELRUNLENGTH {length} ... {WIDTH width {spacing} ...} ...`.
    ParallelRunLength {
        /// The parallel run lengths, one per column.
        lengths: Vec<L>,
        /// The widths, one per row.
        widths: Vec<L>,
        /// The spacings, row by row: `widths.len() * lengths.len()` values.
        spacing: Vec<L>,
    },
    /// `TWOWIDTHS {WIDTH width [PRL runLength] {spacing} ...} ...`.
    TwoWidths {
        /// The rows.
        rows: Vec<TwoWidthsRow<L>>,
    },
    /// `INFLUENCE {WIDTH width WITHIN distance SPACING spacing} ...`.
    Influence {
        /// The rows: width, distance and spacing.
        rows: Vec<(L, L, L)>,
    },
    /// `ORTHOGONAL {WITHIN cutWithin SPACING orthoSpacing} ...` of a cut layer (LEF/DEF 6.0
    /// p108).
    Orthogonal {
        /// The rows: distance and spacing.
        rows: Vec<(L, L)>,
    },
}

/// One row of a `TWOWIDTHS` table.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq)]
pub struct TwoWidthsRow<L = Dbu> {
    /// The width.
    pub width: L,
    /// `PRL runLength`.
    pub prl: Option<L>,
    /// The spacings, one per row of the table.
    pub spacing: Vec<L>,
}

/// A `MINSTEP` statement.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq)]
pub struct MinStep<L = Dbu> {
    /// The minimum step length.
    pub length: L,
    /// `INSIDECORNER`, `OUTSIDECORNER` or `STEP`.
    pub kind: Option<MinStepKind>,
    /// `LENGTHSUM maxLength`.
    pub length_sum: Option<L>,
    /// `MAXEDGES maxEdges`.
    pub max_edges: Option<u32>,
}

/// The kind of a `MINSTEP` rule.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, Copy, PartialEq, Eq)]
pub enum MinStepKind {
    /// `INSIDECORNER`.
    InsideCorner,
    /// `OUTSIDECORNER`.
    OutsideCorner,
    /// `STEP`.
    Step,
}

/// A `MINENCLOSEDAREA` statement.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq)]
pub struct MinEnclosedArea<L = Dbu> {
    /// The minimum enclosed area in square microns.
    pub area_um2: f64,
    /// `WIDTH width`.
    pub width: Option<L>,
}

/// An `ENCLOSURE` statement of a cut layer.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq)]
pub struct Enclosure<L = Dbu> {
    /// `ABOVE` or `BELOW`; `None` for both.
    pub side: Option<EnclosureSide>,
    /// The overhang on two opposite sides.
    pub overhang1: L,
    /// The overhang on the other two sides.
    pub overhang2: L,
    /// `WIDTH minWidth`.
    pub width: Option<L>,
    /// `EXCEPTEXTRACUT cutWithin`.
    pub except_extra_cut: Option<L>,
    /// `LENGTH minLength`.
    pub length: Option<L>,
}

/// The side of an `ENCLOSURE`.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, Copy, PartialEq, Eq)]
pub enum EnclosureSide {
    /// The routing layer above the cut.
    Above,
    /// The routing layer below the cut.
    Below,
}

fn opt<A: Copy, B>(v: Option<A>, f: &mut impl FnMut(A) -> B) -> Option<B> {
    v.map(&mut *f)
}

fn two<A: Copy, B>(v: (A, A), f: &mut impl FnMut(A) -> B) -> (B, B) {
    (f(v.0), f(v.1))
}

impl<A: Copy, M> LayerRules<A, M> {
    /// The same rules with every length passed through `f` and every layer reference through
    /// `g`, in field order.
    pub fn map<B, P>(
        &self,
        f: &mut impl FnMut(A) -> B,
        g: &mut impl FnMut(&M) -> P,
    ) -> LayerRules<B, P> {
        let f = std::cell::RefCell::new(f);
        self.map_split(
            &mut |a| (f.borrow_mut())(a),
            &mut |a| (f.borrow_mut())(a),
            g,
        )
    }

    /// Like [`LayerRules::map`], with the lengths of the `LEF58_*` property rules (end of
    /// line, routing spacing tables, keep-out, corner spacing, width tables, pitch, cut classes,
    /// cut spacing tables and cut enclosures, area rules, line end enclosures) passed through `h` instead of `f`.
    pub fn map_split<B, P>(
        &self,
        f: &mut impl FnMut(A) -> B,
        h: &mut impl FnMut(A) -> B,
        g: &mut impl FnMut(&M) -> P,
    ) -> LayerRules<B, P> {
        LayerRules {
            grid: opt(self.grid, f),
            min_width: opt(self.min_width, f),
            max_width: opt(self.max_width, f),
            area_um2: self.area_um2,
            area_rules: self.area_rules.iter().map(|r| r.map(h)).collect(),
            eol_enclosures: self.eol_enclosures.iter().map(|r| r.map(h)).collect(),
            thickness_um: self.thickness_um,
            spacing: self
                .spacing
                .iter()
                .map(|s| Spacing {
                    min: f(s.min),
                    rule: s.rule.map(f, g),
                })
                .collect(),
            spacing_tables: self.spacing_tables.iter().map(|t| t.map(f)).collect(),
            routing_spacing_tables: self
                .routing_spacing_tables
                .iter()
                .map(|t| t.map(h))
                .collect(),
            min_step: self
                .min_step
                .iter()
                .map(|m| MinStep {
                    length: f(m.length),
                    kind: m.kind,
                    length_sum: opt(m.length_sum, f),
                    max_edges: m.max_edges,
                })
                .collect(),
            min_enclosed_area: self
                .min_enclosed_area
                .iter()
                .map(|m| MinEnclosedArea {
                    area_um2: m.area_um2,
                    width: opt(m.width, f),
                })
                .collect(),
            enclosure: self
                .enclosure
                .iter()
                .map(|e| Enclosure {
                    side: e.side,
                    overhang1: f(e.overhang1),
                    overhang2: f(e.overhang2),
                    width: opt(e.width, f),
                    except_extra_cut: opt(e.except_extra_cut, f),
                    length: opt(e.length, f),
                })
                .collect(),
            max_density_pct: self.max_density_pct,
            min_density_pct: self.min_density_pct,
            density_window: self.density_window.map(|w| two(w, f)),
            density_step: opt(self.density_step, f),
            min_size: self
                .min_size
                .iter()
                .map(|m| MinSize {
                    width: f(m.width),
                    length: f(m.length),
                })
                .collect(),
            minimum_cut: self.minimum_cut.iter().map(|m| m.map(f)).collect(),
            antenna: self.antenna.clone(),
            lef58_type: self.lef58_type.clone(),
            eol_spacing: self.eol_spacing.iter().map(|r| r.map(h)).collect(),
            eol_keepout: self.eol_keepout.iter().map(|r| r.map(h)).collect(),
            line_end_gaps: self.line_end_gaps.iter().map(|r| r.map(h)).collect(),
            corner_spacing: self.corner_spacing.iter().map(|r| r.map(h)).collect(),
            width_tables: self.width_tables.iter().map(|r| r.map(h)).collect(),
            pitch: self.pitch.as_ref().map(|p| p.map(h)),
            right_way_on_grid_only: self.right_way_on_grid_only,
            rect_only: self.rect_only,
            wrong_direction_spacing: self.wrong_direction_spacing,
            cut_classes: self.cut_classes.iter().map(|r| r.map(h)).collect(),
            cut_spacing_tables: self
                .cut_spacing_tables
                .iter()
                .map(|r| r.map(h, g))
                .collect(),
            cut_enclosure: self.cut_enclosure.iter().map(|r| r.map(h)).collect(),
            adjacent_cuts: self.adjacent_cuts.iter().map(|r| r.map(h)).collect(),
        }
    }

    /// Every `f64` the rules hold (areas and densities), with a name for messages.
    pub fn reals(&self) -> Vec<(&'static str, f64)> {
        let mut out = Vec::new();
        out.extend(self.area_um2.map(|v| ("AREA", v)));
        out.extend(self.area_rules.iter().map(|r| ("LEF58_AREA", r.area_um2)));
        out.extend(self.thickness_um.map(|v| ("THICKNESS", v)));
        out.extend(self.max_density_pct.map(|v| ("MAXIMUMDENSITY", v)));
        out.extend(self.min_density_pct.map(|v| ("MINIMUMDENSITY", v)));
        for m in &self.min_enclosed_area {
            out.push(("MINENCLOSEDAREA", m.area_um2));
        }
        for s in &self.spacing {
            if let SpacingRule::Cut {
                kind: CutSpacing::Area(a),
                ..
            } = s.rule
            {
                out.push(("SPACING AREA", a));
            }
        }
        for a in &self.antenna {
            out.extend(a.reals());
        }
        out
    }
}

impl<A: Copy, M> SpacingRule<A, M> {
    fn map<B, P>(
        &self,
        f: &mut impl FnMut(A) -> B,
        g: &mut impl FnMut(&M) -> P,
    ) -> SpacingRule<B, P> {
        match self {
            Self::Plain => SpacingRule::Plain,
            Self::Range { lo, hi, then } => SpacingRule::Range {
                lo: f(*lo),
                hi: f(*hi),
                then: match then {
                    RangeThen::None => RangeThen::None,
                    RangeThen::UseLengthThreshold => RangeThen::UseLengthThreshold,
                    RangeThen::Influence { value, stub } => RangeThen::Influence {
                        value: f(*value),
                        stub: stub.map(|s| two(s, f)),
                    },
                    RangeThen::Range(a, b) => RangeThen::Range(f(*a), f(*b)),
                },
            },
            Self::LengthThreshold { max_length, range } => SpacingRule::LengthThreshold {
                max_length: f(*max_length),
                range: range.map(|r| two(r, f)),
            },
            Self::EndOfLine {
                width,
                within,
                parallel,
            } => SpacingRule::EndOfLine {
                width: f(*width),
                within: f(*within),
                parallel: parallel.as_ref().map(|p| ParallelEdge {
                    space: f(p.space),
                    within: f(p.within),
                    two_edges: p.two_edges,
                }),
            },
            Self::SameNet { pg_only } => SpacingRule::SameNet { pg_only: *pg_only },
            Self::NotchLength(v) => SpacingRule::NotchLength(f(*v)),
            Self::EndOfNotch {
                width,
                spacing,
                length,
            } => SpacingRule::EndOfNotch {
                width: f(*width),
                spacing: f(*spacing),
                length: f(*length),
            },
            Self::Cut {
                center_to_center,
                same_net,
                kind,
            } => SpacingRule::Cut {
                center_to_center: *center_to_center,
                same_net: *same_net,
                kind: match kind {
                    CutSpacing::Plain => CutSpacing::Plain,
                    CutSpacing::Layer { layer, stack } => CutSpacing::Layer {
                        layer: g(layer),
                        stack: *stack,
                    },
                    CutSpacing::AdjacentCuts {
                        cuts,
                        within,
                        except_same_pg,
                    } => CutSpacing::AdjacentCuts {
                        cuts: *cuts,
                        within: f(*within),
                        except_same_pg: *except_same_pg,
                    },
                    CutSpacing::ParallelOverlap => CutSpacing::ParallelOverlap,
                    CutSpacing::Area(a) => CutSpacing::Area(*a),
                },
            },
        }
    }
}

impl<A: Copy> SpacingTable<A> {
    fn map<B>(&self, f: &mut impl FnMut(A) -> B) -> SpacingTable<B> {
        match self {
            Self::ParallelRunLength {
                lengths,
                widths,
                spacing,
            } => SpacingTable::ParallelRunLength {
                lengths: lengths.iter().map(|v| f(*v)).collect(),
                widths: widths.iter().map(|v| f(*v)).collect(),
                spacing: spacing.iter().map(|v| f(*v)).collect(),
            },
            Self::TwoWidths { rows } => SpacingTable::TwoWidths {
                rows: rows
                    .iter()
                    .map(|r| TwoWidthsRow {
                        width: f(r.width),
                        prl: opt(r.prl, f),
                        spacing: r.spacing.iter().map(|v| f(*v)).collect(),
                    })
                    .collect(),
            },
            Self::Influence { rows } => SpacingTable::Influence {
                rows: rows.iter().map(|&(a, b, c)| (f(a), f(b), f(c))).collect(),
            },
            Self::Orthogonal { rows } => SpacingTable::Orthogonal {
                rows: rows.iter().map(|&(a, b)| (f(a), f(b))).collect(),
            },
        }
    }
}

impl SpacingTable {
    /// True when the table has the shape its kind needs: a `PARALLELRUNLENGTH` table has
    /// `widths.len() * lengths.len()` spacings, and every `TWOWIDTHS` row as many spacings as
    /// there are rows.
    #[must_use]
    pub fn well_formed(&self) -> bool {
        match self {
            Self::ParallelRunLength {
                lengths,
                widths,
                spacing,
            } => {
                !lengths.is_empty()
                    && !widths.is_empty()
                    && widths.len().checked_mul(lengths.len()) == Some(spacing.len())
            }
            Self::TwoWidths { rows } => {
                !rows.is_empty() && rows.iter().all(|r| r.spacing.len() == rows.len())
            }
            Self::Influence { rows } => !rows.is_empty(),
            Self::Orthogonal { rows } => !rows.is_empty(),
        }
    }
}

impl<L, N> LayerRules<L, N> {
    /// The layer references the rules hold.
    pub fn layer_refs(&self) -> impl Iterator<Item = &N> {
        let tables = self
            .cut_spacing_tables
            .iter()
            .filter_map(|t| t.layer.as_ref().map(|l| &l.layer));
        self.spacing
            .iter()
            .filter_map(|s| match &s.rule {
                SpacingRule::Cut {
                    kind: CutSpacing::Layer { layer, .. },
                    ..
                } => Some(layer),
                _ => None,
            })
            .chain(tables)
    }

    /// True when the layer has no rule.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.grid.is_none()
            && self.min_width.is_none()
            && self.max_width.is_none()
            && self.area_um2.is_none()
            && self.area_rules.is_empty()
            && self.eol_enclosures.is_empty()
            && self.thickness_um.is_none()
            && self.spacing.is_empty()
            && self.spacing_tables.is_empty()
            && self.routing_spacing_tables.is_empty()
            && self.min_step.is_empty()
            && self.min_enclosed_area.is_empty()
            && self.enclosure.is_empty()
            && self.max_density_pct.is_none()
            && self.min_density_pct.is_none()
            && self.density_window.is_none()
            && self.density_step.is_none()
            && self.min_size.is_empty()
            && self.minimum_cut.is_empty()
            && self.antenna.is_empty()
            && self.lef58_type.is_none()
            && self.eol_spacing.is_empty()
            && self.eol_keepout.is_empty()
            && self.line_end_gaps.is_empty()
            && self.corner_spacing.is_empty()
            && self.width_tables.is_empty()
            && self.pitch.is_none()
            && self.right_way_on_grid_only.is_none()
            && self.rect_only.is_none()
            && !self.wrong_direction_spacing
            && self.cut_classes.is_empty()
            && self.cut_spacing_tables.is_empty()
            && self.cut_enclosure.is_empty()
            && self.adjacent_cuts.is_empty()
    }
}

/// The stored layer rules that the rule checker of the routing design (page
/// `design/routing/detailed-routing`, "The rule checker") does not cover: it checks minimum
/// width, spacing from the width and parallel run length table and plain spacing, cut spacing
/// and enclosure, area, enclosed area, end of line spacing, minimum step and the grid. Every
/// other stored rule is listed here by its LEF name.
fn unhonoured_in(r: &LayerRules) -> Vec<&'static str> {
    let mut out: Vec<&'static str> = Vec::new();
    let mut add = |name: &'static str| {
        if !out.contains(&name) {
            out.push(name);
        }
    };
    if r.max_width.is_some() {
        add("MAXWIDTH");
    }
    for s in &r.spacing {
        match &s.rule {
            SpacingRule::SameNet { .. } => add("SPACING SAMENET"),
            SpacingRule::NotchLength(_) => add("SPACING NOTCHLENGTH"),
            SpacingRule::EndOfNotch { .. } => add("SPACING ENDOFNOTCHWIDTH"),
            SpacingRule::LengthThreshold { .. } => add("SPACING LENGTHTHRESHOLD"),
            SpacingRule::Range {
                then: RangeThen::Influence { .. },
                ..
            } => add("SPACING RANGE INFLUENCE"),
            _ => {}
        }
    }
    for t in &r.spacing_tables {
        match t {
            SpacingTable::ParallelRunLength { .. } => {}
            SpacingTable::TwoWidths { .. } => add("SPACINGTABLE TWOWIDTHS"),
            SpacingTable::Influence { .. } => add("SPACINGTABLE INFLUENCE"),
            SpacingTable::Orthogonal { .. } => add("SPACINGTABLE ORTHOGONAL"),
        }
    }
    if r.max_density_pct.is_some() {
        add("MAXIMUMDENSITY");
    }
    if r.min_density_pct.is_some() {
        add("MINIMUMDENSITY");
    }
    if r.density_window.is_some() {
        add("DENSITYCHECKWINDOW");
    }
    if r.density_step.is_some() {
        add("DENSITYCHECKSTEP");
    }
    out
}

/// True when the layer has a routing spacing table of the kind `is` with a `SAMEMASK` or
/// `MASK` clause.
fn has_masked_table(r: &LayerRules, is: fn(&RoutingTableKind) -> bool) -> bool {
    r.routing_spacing_tables.iter().any(|t| {
        is(&t.kind)
            && (t.same_mask || matches!(t.kind, RoutingTableKind::TwoWidths { mask: Some(_), .. }))
    })
}

/// The stored property, size, cut and antenna rules of a layer, by name: none of them is used
/// by the router yet.
fn unused_in(r: &LayerRules) -> Vec<&'static str> {
    [
        ("MINSIZE", !r.min_size.is_empty()),
        ("MINIMUMCUT", !r.minimum_cut.is_empty()),
        ("antenna rules", !r.antenna.is_empty()),
        ("LEF58_SPACING ENDOFLINE", !r.eol_spacing.is_empty()),
        ("LEF58_EOLKEEPOUT", !r.eol_keepout.is_empty()),
        ("LEF58_LINEENDGAP", !r.line_end_gaps.is_empty()),
        (
            "LEF58_EOLKEEPOUT MASK, DIFFMASK or SAMEMASK",
            r.eol_keepout.iter().any(|k| k.mask.is_some()),
        ),
        ("LEF58_CORNERSPACING", !r.corner_spacing.is_empty()),
        ("LEF58_WIDTHTABLE", !r.width_tables.is_empty()),
        ("LEF58_PITCH", r.pitch.is_some()),
        (
            "LEF58_SPACINGTABLE PARALLELRUNLENGTH",
            has_masked_table(r, |k| {
                matches!(k, RoutingTableKind::ParallelRunLength { .. })
            }),
        ),
        (
            "LEF58_SPACINGTABLE TWOWIDTHS",
            has_masked_table(r, |k| matches!(k, RoutingTableKind::TwoWidths { .. })),
        ),
        (
            "LEF58_SPACINGTABLE DIRECTIONALSPANLENGTH",
            has_masked_table(r, |k| {
                matches!(k, RoutingTableKind::DirectionalSpanLength(_))
            }),
        ),
        (
            "LEF58_RIGHTWAYONGRIDONLY",
            r.right_way_on_grid_only.is_some(),
        ),
        ("LEF58_RECTONLY", r.rect_only.is_some()),
        (
            "LEF58_SPACINGTABLE CUTCLASS",
            !r.cut_spacing_tables.is_empty(),
        ),
        (
            "LEF58_SPACINGTABLE CUTCLASS SAMEMASK",
            r.cut_spacing_tables.iter().any(|t| t.same_mask),
        ),
        ("LEF58_ENCLOSURE", !r.cut_enclosure.is_empty()),
    ]
    .into_iter()
    .filter_map(|(name, has)| has.then_some(name))
    .collect()
}

/// True for an entry of [`unused_in`] that stands for a mask clause of the wires of a routing
/// layer only, which the router honours.
fn of_wire_masks(name: &str) -> bool {
    matches!(
        name,
        "LEF58_EOLKEEPOUT MASK, DIFFMASK or SAMEMASK"
            | "LEF58_SPACINGTABLE PARALLELRUNLENGTH"
            | "LEF58_SPACINGTABLE TWOWIDTHS"
            | "LEF58_SPACINGTABLE DIRECTIONALSPANLENGTH"
    )
}

/// One warning for each layer and each stored rule of it that the router does not honour, in
/// layer order: `DB0038` for the rules of `unhonoured_in`, then `DB0041` for those of
/// `unused_in`. The function returns them; it does not print or record them.
#[must_use]
pub fn unhonoured_rule_warnings(lib: &Library) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    for (layer, rules) in lib.layers.iter().zip(&lib.route.layers) {
        let tagged = unhonoured_in(rules)
            .into_iter()
            .map(|r| (crate::error::DB0038, r))
            .chain(
                // Cuts are given no mask; wires are, on layers whose tracks have masks.
                (layer.masks.is_some() && layer.kind != LayerKind::Routing)
                    .then_some("MASK")
                    .into_iter()
                    .chain(
                        unused_in(rules)
                            .into_iter()
                            .filter(|r| layer.kind != LayerKind::Routing || !of_wire_masks(r)),
                    )
                    .map(|r| (crate::error::DB0041, r)),
            );
        for (code, rule) in tagged {
            out.push(Diagnostic::new(
                code,
                format!(
                    "layer {}: the router does not honour the rule {rule}",
                    layer.name
                ),
            ));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::super::rules::{AreaEdgeLength, EolEnclosureNeed, SpanLengthTable};
    use super::*;

    #[test]
    fn the_four_enclosure_choices_turn_each_layer_by_itself() {
        let p = |x, y| Point { x, y };
        assert_eq!(
            enclosure_choices((1, 2), (3, 4)),
            [
                (p(1, 2), p(3, 4)),
                (p(1, 2), p(4, 3)),
                (p(2, 1), p(3, 4)),
                (p(2, 1), p(4, 3)),
            ]
        );
    }

    fn params() -> ViaParams {
        ViaParams {
            rule: "r".into(),
            cut_size: Point { x: 20, y: 20 },
            cut_spacing: Point { x: 30, y: 30 },
            enc_bottom: Point { x: 20, y: 50 },
            enc_top: Point { x: 50, y: 20 },
            rows: 2,
            cols: 3,
            origin: Point::default(),
            offset_bottom: Point::default(),
            offset_top: Point::default(),
            pattern: None,
        }
    }

    fn r(x0: Dbu, y0: Dbu, x1: Dbu, y1: Dbu) -> Rect {
        Rect {
            lo: Point { x: x0, y: y0 },
            hi: Point { x: x1, y: y1 },
        }
    }

    /// LEF/DEF 6.0 Example 1-21: two rows and three columns of 20 x 20 cuts, 30 apart.
    #[test]
    fn generated_via_shapes_follow_the_reference_example() {
        let (bot, cut, top) = (LayerId::new(0), LayerId::new(1), LayerId::new(2));
        let s = params().shapes(bot, cut, top).unwrap();
        // The array is 3 * 20 + 2 * 30 = 120 wide and 2 * 20 + 30 = 70 high.
        assert_eq!(
            s[0],
            Shape {
                mask: None,
                layer: bot,
                rect: r(-80, -85, 80, 85)
            }
        );
        assert_eq!(
            s[1],
            Shape {
                mask: None,
                layer: top,
                rect: r(-110, -55, 110, 55)
            }
        );
        assert_eq!(s.len(), 2 + 6);
        assert_eq!(
            s[2],
            Shape {
                mask: None,
                layer: cut,
                rect: r(-60, -35, -40, -15)
            }
        );
        assert_eq!(
            s[7],
            Shape {
                mask: None,
                layer: cut,
                rect: r(40, 15, 60, 35)
            }
        );
    }

    /// Example 1-21 with `ORIGIN 10 -10` and `OFFSET 0 0 20 -20`.
    #[test]
    fn origin_and_offset_shift_the_shapes() {
        let (bot, cut, top) = (LayerId::new(0), LayerId::new(1), LayerId::new(2));
        let mut p = params();
        p.origin = Point { x: 10, y: -10 };
        p.offset_top = Point { x: 20, y: -20 };
        let s = p.shapes(bot, cut, top).unwrap();
        assert_eq!(s[0].rect, r(-70, -95, 90, 75));
        assert_eq!(s[1].rect, r(-80, -85, 140, 25));
        assert_eq!(s[2].rect, r(-50, -45, -30, -25));
    }

    #[test]
    fn patterned_or_odd_arrays_have_no_shapes() {
        let l = LayerId::new(0);
        let mut p = params();
        p.pattern = Some("2_F_1_D".into());
        assert_eq!(p.shapes(l, l, l), None);
        let mut p = params();
        p.cut_size.x = 21;
        assert_eq!(p.shapes(l, l, l), None);
        let mut p = params();
        p.rows = 1 << 9;
        p.cols = 1 << 8;
        assert_eq!(p.shapes(l, l, l), None);
    }

    #[test]
    fn rules_outside_the_checker_are_listed_once() {
        let sp = |rule| Spacing { min: 1, rule };
        let mut r = LayerRules::default();
        assert_eq!(unhonoured_in(&r), Vec::<&str>::new());
        r.max_width = Some(9);
        r.spacing = vec![
            sp(SpacingRule::Plain),
            sp(SpacingRule::Range {
                lo: 1,
                hi: 2,
                then: RangeThen::None,
            }),
            sp(SpacingRule::EndOfLine {
                width: 1,
                within: 1,
                parallel: None,
            }),
            sp(SpacingRule::SameNet { pg_only: false }),
            sp(SpacingRule::SameNet { pg_only: true }),
            sp(SpacingRule::NotchLength(2)),
            sp(SpacingRule::EndOfNotch {
                width: 1,
                spacing: 1,
                length: 1,
            }),
            sp(SpacingRule::LengthThreshold {
                max_length: 5,
                range: None,
            }),
            sp(SpacingRule::Range {
                lo: 1,
                hi: 2,
                then: RangeThen::Influence {
                    value: 3,
                    stub: None,
                },
            }),
        ];
        r.spacing_tables = vec![
            SpacingTable::ParallelRunLength {
                lengths: vec![0],
                widths: vec![0],
                spacing: vec![1],
            },
            SpacingTable::TwoWidths { rows: Vec::new() },
            SpacingTable::Influence { rows: Vec::new() },
            SpacingTable::Orthogonal { rows: Vec::new() },
        ];
        r.max_density_pct = Some(70.0);
        r.min_density_pct = Some(10.0);
        r.density_window = Some((1, 1));
        r.density_step = Some(1);
        assert_eq!(
            unhonoured_in(&r),
            [
                "MAXWIDTH",
                "SPACING SAMENET",
                "SPACING NOTCHLENGTH",
                "SPACING ENDOFNOTCHWIDTH",
                "SPACING LENGTHTHRESHOLD",
                "SPACING RANGE INFLUENCE",
                "SPACINGTABLE TWOWIDTHS",
                "SPACINGTABLE INFLUENCE",
                "SPACINGTABLE ORTHOGONAL",
                "MAXIMUMDENSITY",
                "MINIMUMDENSITY",
                "DENSITYCHECKWINDOW",
                "DENSITYCHECKSTEP",
            ]
        );
    }

    #[test]
    fn the_lengths_of_an_area_rule_are_property_lengths() {
        let r = LayerRules::<Dbu, LayerId> {
            area_rules: vec![AreaRule {
                area_um2: 0.5,
                mask: Some(2),
                except_min_width: Some(1),
                except_edge_length: Some(AreaEdgeLength {
                    min: Some(2),
                    max: 3,
                }),
                except_min_size: vec![MinSize {
                    width: 4,
                    length: 5,
                }],
                except_step: Some((6, 7)),
                rect_width: Some(8),
                except_rectangle: true,
            }],
            ..LayerRules::default()
        };
        assert!(!r.is_empty());
        let m: LayerRules = r.map_split(&mut |v| v, &mut |v| v * 10, &mut |l| *l);
        let a = &m.area_rules[..];
        assert_eq!(a.len(), 1);
        assert_eq!(
            (a[0].area_um2, a[0].mask, a[0].except_rectangle),
            (0.5, Some(2), true)
        );
        assert_eq!(
            (a[0].except_min_width, a[0].rect_width, a[0].except_step),
            (Some(10), Some(80), Some((60, 70)))
        );
        assert_eq!(
            a[0].except_edge_length,
            Some(AreaEdgeLength {
                min: Some(20),
                max: 30
            })
        );
        assert_eq!(
            (
                a[0].except_min_size[0].width,
                a[0].except_min_size[0].length
            ),
            (40, 50)
        );
    }

    #[test]
    fn the_lengths_of_a_line_end_enclosure_are_property_lengths() {
        let rule = |need| EolEnclosure {
            eol_width: 1,
            mask: Some(2),
            cut_within: Some(2),
            except_no_cut: Some((3, 4)),
            cut_class: Some("a".to_owned()),
            side: None,
            need,
        };
        let r = LayerRules::<Dbu, LayerId> {
            eol_enclosures: vec![
                rule(EolEnclosureNeed::Spacings(vec![(5, 6), (7, 8)])),
                rule(EolEnclosureNeed::ExceptSpacing {
                    enclosure: 9,
                    spacing: 10,
                }),
            ],
            ..LayerRules::default()
        };
        assert!(!r.is_empty());
        let m: LayerRules = r.map_split(&mut |v| v, &mut |v| v * 10, &mut |l| *l);
        let e = &m.eol_enclosures;
        assert_eq!(
            (
                e[0].eol_width,
                e[0].cut_within,
                e[0].except_no_cut,
                e[0].mask
            ),
            (10, Some(20), Some((30, 40)), Some(2))
        );
        assert_eq!(e[0].cut_class.as_deref(), Some("a"));
        assert_eq!(
            e[0].need,
            EolEnclosureNeed::Spacings(vec![(50, 60), (70, 80)])
        );
        assert_eq!(
            e[1].need,
            EolEnclosureNeed::ExceptSpacing {
                enclosure: 90,
                spacing: 100
            }
        );
    }

    #[test]
    fn a_routing_spacing_table_with_a_mask_clause_is_named_by_its_form_and_all_are_mapped() {
        let table = |kind| RoutingSpacingTable {
            wrong_direction: true,
            same_mask: false,
            except_eol: Some(3),
            kind,
        };
        let mut r = LayerRules::<Dbu, LayerId>::default();
        assert!(r.is_empty());
        r.routing_spacing_tables = vec![table(RoutingTableKind::TwoWidths {
            mask: None,
            rows: vec![TwoWidthsRow {
                width: 1,
                prl: Some(-2),
                spacing: vec![4],
            }],
        })];
        assert!(!r.is_empty());
        // The rule checker reads a table without a mask clause.
        assert_eq!(unused_in(&r), Vec::<&str>::new());
        let mut masked = r.clone();
        if let RoutingTableKind::TwoWidths { mask, .. } = &mut masked.routing_spacing_tables[0].kind
        {
            *mask = Some(1);
        }
        assert_eq!(unused_in(&masked), ["LEF58_SPACINGTABLE TWOWIDTHS"]);
        assert_eq!(unhonoured_in(&r), Vec::<&str>::new());
        // The lengths of a property table go through the second function.
        let m: LayerRules = r.map_split(&mut |v| v, &mut |v| v * 10, &mut |l| *l);
        let RoutingTableKind::TwoWidths { rows, .. } = &m.routing_spacing_tables[0].kind else {
            panic!()
        };
        assert_eq!(m.routing_spacing_tables[0].except_eol, Some(30));
        assert_eq!(
            (rows[0].width, rows[0].prl, &rows[0].spacing[..]),
            (10, Some(-20), &[40][..])
        );
        r.routing_spacing_tables = vec![
            table(RoutingTableKind::ParallelRunLength {
                lengths: vec![0],
                widths: vec![0],
                spacing: vec![1],
                except_within: vec![None],
            }),
            table(RoutingTableKind::DirectionalSpanLength(SpanLengthTable {
                exact_span_lengths: Vec::new(),
                prl: vec![0],
                rows: Vec::new(),
            })),
        ];
        assert_eq!(unused_in(&r), Vec::<&str>::new());
        for t in &mut r.routing_spacing_tables {
            t.same_mask = true;
        }
        assert_eq!(
            unused_in(&r),
            [
                "LEF58_SPACINGTABLE PARALLELRUNLENGTH",
                "LEF58_SPACINGTABLE DIRECTIONALSPANLENGTH"
            ]
        );
    }

    #[test]
    fn table_shape_is_checked() {
        let ok = SpacingTable::ParallelRunLength {
            lengths: vec![0, 10],
            widths: vec![0],
            spacing: vec![1, 2],
        };
        assert!(ok.well_formed());
        let bad = SpacingTable::ParallelRunLength {
            lengths: vec![0, 10],
            widths: vec![0],
            spacing: vec![1],
        };
        assert!(!bad.well_formed());
        let two = SpacingTable::TwoWidths {
            rows: vec![TwoWidthsRow {
                width: 0,
                prl: None,
                spacing: vec![1, 2],
            }],
        };
        assert!(!two.well_formed());
    }
}
