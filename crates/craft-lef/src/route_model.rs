//! LEF layer routing rules in microns and layer names (`f64` and `String`).

use crate::rules_model::{
    AntennaRules, AreaRule, CornerSpacing, CutClass, CutEnclosure, CutSpacingTable, EolEnclosure,
    EolKeepOut, EolSpacing, LineEndGap, MinSize, MinimumCut, Pitch, RectOnly, RightWayOnGridOnly,
    RoutingSpacingTable, WidthTable,
};

/// The routing rules of one layer (LEF/DEF 6.0 chapters 2 and 5). A rule the file does not
/// give is `None` or empty.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct LayerRules {
    /// `MANUFACTURINGGRID` of the layer.
    pub grid: Option<f64>,
    /// `MINWIDTH`.
    pub min_width: Option<f64>,
    /// `MAXWIDTH`.
    pub max_width: Option<f64>,
    /// `AREA`: the minimum metal area in square microns.
    pub area_um2: Option<f64>,
    /// The `LEF58_AREA` rules, in file order.
    pub area_rules: Vec<AreaRule>,
    /// The `LEF58_ENCLOSUREWITHEOL` rules of a routing layer, in file order (a rule that waits
    /// for a cut class of a later layer comes after the others).
    pub eol_enclosures: Vec<EolEnclosure>,
    /// `THICKNESS` of the layer in microns (a side wall area is the perimeter times it).
    pub thickness_um: Option<f64>,
    /// The `SPACING` statements, in file order.
    pub spacing: Vec<Spacing>,
    /// The `SPACINGTABLE` statements, in file order.
    pub spacing_tables: Vec<SpacingTable>,
    /// The routing layer `LEF58_SPACINGTABLE` tables, in file order. The classic
    /// `SPACINGTABLE` statements are in `spacing_tables`.
    pub routing_spacing_tables: Vec<RoutingSpacingTable>,
    /// The `MINSTEP` statements, in file order.
    pub min_step: Vec<MinStep>,
    /// The `MINENCLOSEDAREA` statements, in file order.
    pub min_enclosed_area: Vec<MinEnclosedArea>,
    /// The `ENCLOSURE` statements of a cut layer, in file order.
    pub enclosure: Vec<Enclosure>,
    /// `MAXIMUMDENSITY` in percent.
    pub max_density_pct: Option<f64>,
    /// `MINIMUMDENSITY` in percent.
    pub min_density_pct: Option<f64>,
    /// `DENSITYCHECKWINDOW`: length and width.
    pub density_window: Option<(f64, f64)>,
    /// `DENSITYCHECKSTEP`.
    pub density_step: Option<f64>,
    /// The `MINSIZE` pairs, in file order.
    pub min_size: Vec<MinSize>,
    /// The `MINIMUMCUT` statements, in file order.
    pub minimum_cut: Vec<MinimumCut>,
    /// The antenna rules, one entry per oxide model in order of first use.
    pub antenna: Vec<AntennaRules>,
    /// `LEF58_TYPE`: the type keyword, such as `NWELL`.
    pub lef58_type: Option<String>,
    /// The `LEF58_SPACING` end-of-line rules, in file order.
    pub eol_spacing: Vec<EolSpacing>,
    /// The `LEF58_EOLKEEPOUT` rules, in file order.
    pub eol_keepout: Vec<EolKeepOut>,
    /// The `LEF58_LINEENDGAP` conditions, in file order.
    pub line_end_gaps: Vec<LineEndGap>,
    /// The `LEF58_CORNERSPACING` rules, in file order.
    pub corner_spacing: Vec<CornerSpacing>,
    /// The `LEF58_WIDTHTABLE` rules, in file order.
    pub width_tables: Vec<WidthTable>,
    /// `LEF58_PITCH`.
    pub pitch: Option<Pitch>,
    /// `LEF58_RIGHTWAYONGRIDONLY`.
    pub right_way_on_grid_only: Option<RightWayOnGridOnly>,
    /// `LEF58_RECTONLY`.
    pub rect_only: Option<RectOnly>,
    /// `LEF58_MINWIDTH` with `WRONGDIRECTION`: the least width of a wire against the direction of
    /// the layer.
    pub wrong_way_min_width: Option<f64>,
    /// A `LEF58_SPACING` clause with `WRONGDIRECTION` was in the file. The rule itself is
    /// lost (note `LEF0003`); the flag tells a router that wires against the direction of
    /// the layer that the layer has such a rule.
    pub wrong_direction_spacing: bool,
    /// The `LEF58_CUTCLASS` classes of a cut layer, in file order. Rules name a class by its
    /// index here.
    pub cut_classes: Vec<CutClass>,
    /// The `LEF58_SPACINGTABLE` cut class tables of a cut layer, in file order.
    pub cut_spacing_tables: Vec<CutSpacingTable>,
    /// The `LEF58_ENCLOSURE` rules of a cut layer, in file order.
    pub cut_enclosure: Vec<CutEnclosure>,
    /// The `LEF58_SPACING ... ADJACENTCUTS` rules of a cut layer, in file order.
    pub adjacent_cuts: Vec<crate::rules_model::AdjacentCuts>,
}

/// A `SPACING` statement.
#[derive(Debug, Clone, PartialEq)]
pub struct Spacing {
    /// The minimum spacing.
    pub min: f64,
    /// Where it applies.
    pub rule: SpacingRule,
}

/// The clauses of a `SPACING` statement (routing layer: LEF/DEF 6.0 p332 and 5.8 p318; cut
/// layer: 6.0 p108).
#[derive(Debug, Clone, PartialEq)]
pub enum SpacingRule {
    /// No clause: between any two shapes.
    Plain,
    /// `RANGE minWidth maxWidth` and what follows it.
    Range {
        /// The lower bound of the wire width.
        lo: f64,
        /// The upper bound of the wire width.
        hi: f64,
        /// The clause after the range.
        then: RangeThen,
    },
    /// `LENGTHTHRESHOLD maxLength [RANGE minWidth maxWidth]` (LEF 5.8).
    LengthThreshold {
        /// The parallel run length below which the spacing applies.
        max_length: f64,
        /// The width range.
        range: Option<(f64, f64)>,
    },
    /// `ENDOFLINE eolWidth WITHIN eolWithin [PARALLELEDGE ...]`.
    EndOfLine {
        /// The end-of-line width.
        width: f64,
        /// The distance beyond the line end.
        within: f64,
        /// The `PARALLELEDGE` clause.
        parallel: Option<ParallelEdge>,
    },
    /// `SAMENET [PGONLY]`.
    SameNet {
        /// `PGONLY`.
        pg_only: bool,
    },
    /// `NOTCHLENGTH minNotchLength`.
    NotchLength(f64),
    /// `ENDOFNOTCHWIDTH w NOTCHSPACING s NOTCHLENGTH l`.
    EndOfNotch {
        /// The end-of-notch width.
        width: f64,
        /// The notch spacing.
        spacing: f64,
        /// The notch length.
        length: f64,
    },
    /// A cut layer spacing.
    Cut {
        /// `CENTERTOCENTER`.
        center_to_center: bool,
        /// `SAMENET`.
        same_net: bool,
        /// The clause after them.
        kind: CutSpacing,
    },
}

/// The clause after `RANGE minWidth maxWidth`.
#[derive(Debug, Clone, PartialEq)]
pub enum RangeThen {
    /// Nothing.
    None,
    /// `USELENGTHTHRESHOLD` (LEF 5.8).
    UseLengthThreshold,
    /// `INFLUENCE value [RANGE stubMinWidth stubMaxWidth]`.
    Influence {
        /// The influence distance.
        value: f64,
        /// The stub width range.
        stub: Option<(f64, f64)>,
    },
    /// A second `RANGE minWidth maxWidth`.
    Range(f64, f64),
}

/// `PARALLELEDGE parSpace WITHIN parWithin [TWOEDGES]`.
#[derive(Debug, Clone, PartialEq)]
pub struct ParallelEdge {
    /// The parallel edge spacing.
    pub space: f64,
    /// The parallel edge distance.
    pub within: f64,
    /// `TWOEDGES`.
    pub two_edges: bool,
}

/// The kind of a cut layer spacing.
#[derive(Debug, Clone, PartialEq)]
pub enum CutSpacing {
    /// No further clause.
    Plain,
    /// `LAYER secondLayerName [STACK]`.
    Layer {
        /// The second layer.
        layer: String,
        /// `STACK`.
        stack: bool,
    },
    /// `ADJACENTCUTS {2|3|4} WITHIN cutWithin [EXCEPTSAMEPGNET]`.
    AdjacentCuts {
        /// The number of adjacent cuts.
        cuts: u8,
        /// The distance.
        within: f64,
        /// `EXCEPTSAMEPGNET`.
        except_same_pg: bool,
    },
    /// `PARALLELOVERLAP`.
    ParallelOverlap,
    /// `AREA cutArea` in square microns.
    Area(f64),
}

/// A `SPACINGTABLE` statement.
#[derive(Debug, Clone, PartialEq)]
pub enum SpacingTable {
    /// `PARALLELRUNLENGTH {length} ... {WIDTH width {spacing} ...} ...`.
    ParallelRunLength {
        /// The parallel run lengths, one per column.
        lengths: Vec<f64>,
        /// The widths, one per row.
        widths: Vec<f64>,
        /// The spacings, row by row: `widths.len() * lengths.len()` values.
        spacing: Vec<f64>,
    },
    /// `TWOWIDTHS {WIDTH width [PRL runLength] {spacing} ...} ...`.
    TwoWidths {
        /// The rows.
        rows: Vec<TwoWidthsRow>,
    },
    /// `INFLUENCE {WIDTH width WITHIN distance SPACING spacing} ...`.
    Influence {
        /// The rows: width, distance and spacing.
        rows: Vec<(f64, f64, f64)>,
    },
    /// `ORTHOGONAL {WITHIN cutWithin SPACING orthoSpacing} ...` of a cut layer (LEF/DEF 6.0
    /// p108).
    Orthogonal {
        /// The rows: distance and spacing.
        rows: Vec<(f64, f64)>,
    },
}

/// One row of a `TWOWIDTHS` table.
#[derive(Debug, Clone, PartialEq)]
pub struct TwoWidthsRow {
    /// The width.
    pub width: f64,
    /// `PRL runLength`.
    pub prl: Option<f64>,
    /// The spacings, one per row of the table.
    pub spacing: Vec<f64>,
}

/// A `MINSTEP` statement.
#[derive(Debug, Clone, PartialEq)]
pub struct MinStep {
    /// The minimum step length.
    pub length: f64,
    /// `INSIDECORNER`, `OUTSIDECORNER` or `STEP`.
    pub kind: Option<MinStepKind>,
    /// `LENGTHSUM maxLength`.
    pub length_sum: Option<f64>,
    /// `MAXEDGES maxEdges`.
    pub max_edges: Option<u32>,
}

/// The kind of a `MINSTEP` rule.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MinStepKind {
    /// `INSIDECORNER`.
    InsideCorner,
    /// `OUTSIDECORNER`.
    OutsideCorner,
    /// `STEP`.
    Step,
}

/// A `MINENCLOSEDAREA` statement.
#[derive(Debug, Clone, PartialEq)]
pub struct MinEnclosedArea {
    /// The minimum enclosed area in square microns.
    pub area_um2: f64,
    /// `WIDTH width`.
    pub width: Option<f64>,
}

/// An `ENCLOSURE` statement of a cut layer.
#[derive(Debug, Clone, PartialEq)]
pub struct Enclosure {
    /// `ABOVE` or `BELOW`; `None` for both.
    pub side: Option<EnclosureSide>,
    /// The overhang on two opposite sides.
    pub overhang1: f64,
    /// The overhang on the other two sides.
    pub overhang2: f64,
    /// `WIDTH minWidth`.
    pub width: Option<f64>,
    /// `EXCEPTEXTRACUT cutWithin`.
    pub except_extra_cut: Option<f64>,
    /// `LENGTH minLength`.
    pub length: Option<f64>,
}

/// The side of an `ENCLOSURE`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EnclosureSide {
    /// The routing layer above the cut.
    Above,
    /// The routing layer below the cut.
    Below,
}

impl LayerRules {
    /// The layer references the rules hold.
    pub fn layer_refs(&self) -> impl Iterator<Item = &String> {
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
}
