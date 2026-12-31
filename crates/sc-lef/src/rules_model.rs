//! LEF `LEF58_*` property rules, `MINSIZE`, `MINIMUMCUT`, antenna rules and non-default rules
//! in microns and layer names (`f64` and `String`).

use crate::route_model::EnclosureSide;
use crate::route_model::TwoWidthsRow;

/// `LEF58_SPACING` with `ENDOFLINE` on a routing layer: the end-of-line spacing rule.
#[derive(Debug, Clone, PartialEq)]
pub struct EolSpacing {
    /// The spacing an end of line needs (`SPACING eolSpace`).
    pub space: f64,
    /// An edge shorter than this is an end of line (`ENDOFLINE eolWidth`).
    pub eol_width: f64,
    /// `EXACTWIDTH`: only an edge of exactly `eol_width` is an end of line.
    pub exact_width: bool,
    /// `WRONGDIRSPACING wrongDirSpace`: the spacing in the non-preferred direction.
    pub wrong_dir_space: Option<f64>,
    /// `OPPOSITEWIDTH oppositeWidth`.
    pub opposite_width: Option<f64>,
    /// `WITHIN eolWithin`: how far beside the line end the rule looks.
    pub within: f64,
    /// The second value after `WITHIN`: the distance in the non-preferred direction.
    pub wrong_dir_within: Option<f64>,
    /// `SAMEMASK`.
    pub same_mask: bool,
    /// `ENDPRLSPACING endPrlSpace PRL endPrl`: spacing and parallel run length.
    pub end_prl: Option<(f64, f64)>,
    /// `ENDTOEND ...`: the spacing between two line ends.
    pub end_to_end: Option<EolEndToEnd>,
    /// `MAXLENGTH` or `MINLENGTH`.
    pub length: Option<EolLength>,
    /// `PARALLELEDGE ...`.
    pub parallel_edge: Option<EolParallelEdge>,
    /// `ENCLOSECUT ...`.
    pub enclose_cut: Option<EolEncloseCut>,
}

/// `ENDTOEND endToEndSpace [oneCutSpace twoCutSpace] [EXTENSION ext [wrongDirExt]]
/// [OTHERENDWIDTH w]`.
#[derive(Debug, Clone, PartialEq)]
pub struct EolEndToEnd {
    /// The end-to-end spacing.
    pub space: f64,
    /// The spacings for one and for two cuts.
    pub cut_space: Option<(f64, f64)>,
    /// `EXTENSION`: the extension and the one in the non-preferred direction.
    pub extension: Option<(f64, Option<f64>)>,
    /// `OTHERENDWIDTH`.
    pub other_end_width: Option<f64>,
}

/// `MAXLENGTH maxLength` or `MINLENGTH minLength [TWOSIDES]` of an end-of-line rule.
#[derive(Debug, Clone, PartialEq)]
pub enum EolLength {
    /// `MAXLENGTH`.
    Max(f64),
    /// `MINLENGTH`.
    Min {
        /// The length.
        length: f64,
        /// `TWOSIDES`.
        two_sides: bool,
    },
}

/// `PARALLELEDGE [SUBTRACTEOLWIDTH] parSpace WITHIN parWithin [PRL prl] [MINLENGTH len]
/// [TWOEDGES] [SAMEMETAL] [NONEOLCORNERONLY] [PARALLELSAMEMASK]`.
#[derive(Debug, Clone, PartialEq)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "one flag per keyword of the clause"
)]
pub struct EolParallelEdge {
    /// `SUBTRACTEOLWIDTH`.
    pub subtract_eol_width: bool,
    /// The parallel edge spacing.
    pub space: f64,
    /// The parallel edge distance.
    pub within: f64,
    /// `PRL`.
    pub prl: Option<f64>,
    /// `MINLENGTH`.
    pub min_length: Option<f64>,
    /// `TWOEDGES`.
    pub two_edges: bool,
    /// `SAMEMETAL`.
    pub same_metal: bool,
    /// `NONEOLCORNERONLY`.
    pub non_eol_corner_only: bool,
    /// `PARALLELSAMEMASK`.
    pub parallel_same_mask: bool,
}

/// `ENCLOSECUT [BELOW | ABOVE] encloseDist CUTSPACING cutToMetalSpace [ALLCUTS]`.
#[derive(Debug, Clone, PartialEq)]
pub struct EolEncloseCut {
    /// `ABOVE` or `BELOW`; `None` for both.
    pub side: Option<EnclosureSide>,
    /// The enclosure distance.
    pub within: f64,
    /// The cut to metal spacing.
    pub cut_spacing: f64,
    /// `ALLCUTS`.
    pub all_cuts: bool,
}

/// `LEF58_EOLKEEPOUT`: `EOLKEEPOUT {eolWidth | minEolWidth maxEolWidth} EXTENSION backwardExt
/// sideExt forwardExt [EXCEPTWITHIN low high] [CORNERONLY ...] [EXCEPTSAMEMETAL]`.
#[derive(Debug, Clone, PartialEq)]
pub struct EolKeepOut {
    /// An edge shorter than this is an end of line.
    pub eol_width: f64,
    /// The keep-out region behind the line end.
    pub backward: f64,
    /// The keep-out region beside the line end.
    pub side: f64,
    /// The keep-out region beyond the line end.
    pub forward: f64,
    /// `EXCEPTWITHIN low high`.
    pub except_within: Option<(f64, f64)>,
    /// `CORNERONLY`: only the corners of the region count.
    pub corner_only: bool,
    /// The mask clause; `None` when the rule has none.
    pub mask: Option<KeepOutMask>,
    /// The clauses that limit the rule or change its window.
    pub clauses: KeepOutClauses,
}

/// The clauses of a `LEF58_EOLKEEPOUT` rule that limit which line ends and which metal it
/// judges, and `EXACTALIGNED`.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct KeepOutClauses {
    /// `minEolWidth` of the two width form.
    pub lower_width: Option<f64>,
    /// `RIGHTWAYONLY` or `WRONGWAYONLY`.
    pub way: Option<KeepOutWay>,
    /// `EXCEPTFROM FRONTEDGE` or `EXCEPTFROM BACKEDGE`.
    pub except_from: Option<KeepOutEdge>,
    /// `EXACTALIGNED exactForwardExt`.
    pub exact_aligned: Option<f64>,
    /// `OTHEREOL [minEolWidth maxEolWidth]`.
    pub other_eol: Option<KeepOutOtherEol>,
    /// `EXCEPTSAMESIDEMETAL backwardExt1 sideExt1 forwardExt1`.
    pub except_same_side: Option<(f64, f64, f64)>,
    /// `EXCEPTNOOPPSIDEMETAL backwardExt2 sideExt2 forwardExt2`.
    pub except_no_opposite_side: Option<(f64, f64, f64)>,
    /// `EXCEPTLINEENDSPACING spacing` or `EXCEPTLINEENDGAP`.
    pub line_end: Option<KeepOutLineEnd>,
    /// `EOLWITHINCUT withinCut [FROMABOVE | FROMBELOW]`.
    pub within_cut: Option<KeepOutCut>,
    /// `EXCEPTEOLSPACING eolSpacing`.
    pub except_eol_spacing: Option<f64>,
    /// `EXCEPTSAMEMETAL`.
    pub except_same_metal: bool,
}

/// `RIGHTWAYONLY` or `WRONGWAYONLY`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeepOutWay {
    /// The edge of the line end runs in the preferred direction.
    RightWayOnly,
    /// The edge of the line end runs across the preferred direction.
    WrongWayOnly,
}

/// The edge of a keep-out window that `EXCEPTFROM` names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeepOutEdge {
    /// `FRONTEDGE`.
    Front,
    /// `BACKEDGE`.
    Back,
}

/// `OTHEREOL [minEolWidth maxEolWidth]`.
#[derive(Debug, Clone, PartialEq)]
pub struct KeepOutOtherEol {
    /// The widths of the neighbouring line end.
    pub widths: Option<(f64, f64)>,
}

/// `EXCEPTLINEENDSPACING spacing` or `EXCEPTLINEENDGAP`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum KeepOutLineEnd {
    /// `EXCEPTLINEENDSPACING spacing`.
    Spacing(f64),
    /// `EXCEPTLINEENDGAP`.
    Gap,
}

/// `EOLWITHINCUT withinCut [FROMABOVE | FROMBELOW]`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct KeepOutCut {
    /// `withinCut`.
    pub within: f64,
    /// The cut layer: `None` is either of them.
    pub side: Option<EnclosureSide>,
}

/// `LEF58_LINEENDGAP`: `LINEENDGAP gap WIDTH width [MASK maskNum]`.
#[derive(Debug, Clone, PartialEq)]
pub struct LineEndGap {
    /// `gap`.
    pub gap: f64,
    /// `width`.
    pub width: f64,
    /// `MASK maskNum`.
    pub mask: Option<u32>,
}

/// `[MASK maskNum [TWOSIDES] [SAMEMASK] | DIFFMASK | SAMEMASK]` of a keep-out rule.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeepOutMask {
    /// `MASK maskNum`: the mask of the triggering wire.
    Number {
        /// `maskNum`.
        mask: u32,
        /// `TWOSIDES`: a different-mask wire on both sides.
        two_sides: bool,
        /// `SAMEMASK`.
        same_mask: bool,
    },
    /// `DIFFMASK`: only objects of another mask.
    Different,
    /// `SAMEMASK`: only objects of the same mask.
    Same,
}

/// `LEF58_CORNERSPACING`: `CORNERSPACING {CONVEXCORNER ... | CONCAVECORNER ...}
/// [EXCEPTSAMENET | EXCEPTSAMEMETAL] {WIDTH width SPACING spacing [spacing2]}... ;`.
#[derive(Debug, Clone, PartialEq)]
pub struct CornerSpacing {
    /// The corner kind and its clauses.
    pub corner: CornerKind,
    /// `EXCEPTSAMENET` or `EXCEPTSAMEMETAL`.
    pub except_same: Option<ExceptSame>,
    /// The `WIDTH` rows, in file order, widths ascending (`Library::validate` checks it).
    pub rows: Vec<CornerSpacingRow>,
}

/// The corner of a corner spacing rule.
#[derive(Debug, Clone, PartialEq)]
pub enum CornerKind {
    /// `CONVEXCORNER [SAMEMASK] [CORNERONLY within | CORNERTOCORNER] [EXCEPTEOL ...]`.
    Convex {
        /// `SAMEMASK`.
        same_mask: bool,
        /// `CORNERONLY within` or `CORNERTOCORNER`.
        only: Option<ConvexOnly>,
        /// `EXCEPTEOL eolWidth [EXCEPTJOGLENGTH ...]`.
        except_eol: Option<ExceptEol>,
    },
    /// `CONCAVECORNER [MINLENGTH minLength [EXCEPTNOTCH [notchLength]]]`.
    Concave {
        /// `MINLENGTH`.
        min_length: Option<f64>,
        /// `EXCEPTNOTCH`, with its length when given.
        except_notch: Option<Option<f64>>,
    },
}

/// `CORNERONLY within` or `CORNERTOCORNER`.
#[derive(Debug, Clone, PartialEq)]
pub enum ConvexOnly {
    /// `CORNERONLY within`.
    CornerOnly(f64),
    /// `CORNERTOCORNER`.
    CornerToCorner,
}

/// `EXCEPTEOL eolWidth [EXCEPTJOGLENGTH length [EDGELENGTH edgeLength] [INCLUDELSHAPE]]`.
#[derive(Debug, Clone, PartialEq)]
pub struct ExceptEol {
    /// The end-of-line width.
    pub eol_width: f64,
    /// `EXCEPTJOGLENGTH length`.
    pub jog_length: Option<f64>,
    /// `EDGELENGTH edgeLength`.
    pub edge_length: Option<f64>,
    /// `INCLUDELSHAPE`.
    pub include_l_shape: bool,
}

/// `EXCEPTSAMENET` or `EXCEPTSAMEMETAL`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExceptSame {
    /// `EXCEPTSAMENET`.
    Net,
    /// `EXCEPTSAMEMETAL`.
    Metal,
}

/// `WIDTH width SPACING spacing [spacing2]` of a corner spacing rule.
#[derive(Debug, Clone, PartialEq)]
pub struct CornerSpacingRow {
    /// The width from which the row applies.
    pub width: f64,
    /// The spacing.
    pub spacing: f64,
    /// The second spacing, as written. The reference parser takes `spacing` when it is
    /// absent; the library keeps `None`.
    pub spacing2: Option<f64>,
}

/// `LEF58_WIDTHTABLE`: `WIDTHTABLE {width}... [WRONGDIRECTION] [ORTHOGONAL] ;` (LEF/DEF 5.8
/// p374).
#[derive(Debug, Clone, PartialEq)]
pub struct WidthTable {
    /// The legal widths, ascending (`Library::validate` checks it). Every width is exact
    /// except the last, which is a lower bound.
    pub widths: Vec<f64>,
    /// `WRONGDIRECTION`: the widths of wires in the non-preferred direction.
    pub wrong_direction: bool,
    /// `ORTHOGONAL`: the width between two inside corners must reach the first width.
    pub orthogonal: bool,
}

/// `LEF58_PITCH`: `PITCH pitch [pitchY] [FIRSTLASTPITCH firstLastPitch] ;`.
#[derive(Debug, Clone, PartialEq)]
pub struct Pitch {
    /// The pitch, or the x pitch when `pitch_y` is given.
    pub pitch: f64,
    /// The y pitch.
    pub pitch_y: Option<f64>,
    /// `FIRSTLASTPITCH`: the pitch of the first and the last track.
    pub first_last: Option<f64>,
}

/// `MINSIZE minWidth minLength` (LEF/DEF 6.0 p349): one pair of the statement.
#[derive(Debug, Clone, PartialEq)]
pub struct MinSize {
    /// The width.
    pub width: f64,
    /// The length.
    pub length: f64,
}

/// `MINIMUMCUT numCuts WIDTH width [WITHIN cutDistance] [FROMABOVE | FROMBELOW] [LENGTH
/// length WITHIN distance]` (LEF/DEF 6.0 p332).
#[derive(Debug, Clone, PartialEq)]
pub struct MinimumCut {
    /// The cuts a via needs.
    pub cuts: u32,
    /// The wire width above which the rule applies.
    pub width: f64,
    /// `WITHIN cutDistance`.
    pub within: Option<f64>,
    /// `FROMABOVE` or `FROMBELOW`; `None` for both.
    pub from: Option<EnclosureSide>,
    /// `LENGTH length WITHIN distance`.
    pub length: Option<(f64, f64)>,
}

/// `LEF58_RIGHTWAYONGRIDONLY`: `RIGHTWAYONGRIDONLY [CHECKMASK] ;`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RightWayOnGridOnly {
    /// `CHECKMASK`.
    pub check_mask: bool,
}

/// One rule of `LEF58_AREA` (LEF/DEF 5.8, Layer (Routing)): `AREA minArea [MASK maskNum]
/// [EXCEPTMINWIDTH minWidth | [EXCEPTEDGELENGTH {minEdgeLength maxEdgeLength | edgeLength}]
/// [EXCEPTMINSIZE {minWidth minLength}...] [EXCEPTSTEP length1 length2] | RECTWIDTH rectWidth
/// | EXCEPTRECTANGLE] ;`. Lengths are in microns. The `LAYER ... OVERLAP` form is not kept.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct AreaRule {
    /// `minArea` in square microns.
    pub area_um2: f64,
    /// `MASK maskNum`.
    pub mask: Option<u32>,
    /// `EXCEPTMINWIDTH minWidth`.
    pub except_min_width: Option<f64>,
    /// `EXCEPTEDGELENGTH`.
    pub except_edge_length: Option<AreaEdgeLength>,
    /// The `EXCEPTMINSIZE` pairs, in file order.
    pub except_min_size: Vec<MinSize>,
    /// `EXCEPTSTEP length1 length2`.
    pub except_step: Option<(f64, f64)>,
    /// `RECTWIDTH rectWidth`.
    pub rect_width: Option<f64>,
    /// `EXCEPTRECTANGLE`.
    pub except_rectangle: bool,
}

/// One rule of `LEF58_ENCLOSUREWITHEOL` on a routing layer (LEF/DEF 5.8, Layer (Routing)):
/// `ENCLOSUREWITHEOL eolWidth [MASK maskNum] [CUTWITHIN cutWithin]
/// [EXCEPTNOCUTINOTHERMETALLENGTH otherCutDistance otherLength] [CUTCLASS className]
/// [FROMABOVE | FROMBELOW] {ENCLOSURE enclosure EXCEPTLINEENDSPACING spacing
/// | {ENCLOSURESPACING spacing enclosure}...} ;`. Lengths are in microns.
#[derive(Debug, Clone, PartialEq)]
pub struct EolEnclosure {
    /// A line end is an edge shorter than this.
    pub eol_width: f64,
    /// `MASK maskNum`.
    pub mask: Option<u32>,
    /// `CUTWITHIN cutWithin`.
    pub cut_within: Option<f64>,
    /// `EXCEPTNOCUTINOTHERMETALLENGTH otherCutDistance otherLength`.
    pub except_no_cut: Option<(f64, f64)>,
    /// `CUTCLASS className`, a class of a cut layer beside the routing layer.
    pub cut_class: Option<String>,
    /// `FROMABOVE` or `FROMBELOW`; `None` for both.
    pub side: Option<EnclosureSide>,
    /// The enclosure asked for.
    pub need: EolEnclosureNeed,
}

/// The last clause of a `LEF58_ENCLOSUREWITHEOL` rule.
#[derive(Debug, Clone, PartialEq)]
pub enum EolEnclosureNeed {
    /// `ENCLOSURE enclosure EXCEPTLINEENDSPACING spacing`.
    ExceptSpacing {
        /// The overhang at the line end.
        enclosure: f64,
        /// The line end spacing at which the rule does not apply.
        spacing: f64,
    },
    /// `{ENCLOSURESPACING spacing enclosure}...`: (spacing, enclosure), in file order.
    Spacings(Vec<(f64, f64)>),
}

/// `EXCEPTEDGELENGTH {minEdgeLength maxEdgeLength | edgeLength}`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AreaEdgeLength {
    /// `minEdgeLength`; `None` in the form with one length.
    pub min: Option<f64>,
    /// `maxEdgeLength`, or `edgeLength`.
    pub max: f64,
}

/// `LEF58_RECTONLY`: `RECTONLY [EXCEPTNONCOREPINS] ;`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RectOnly {
    /// `EXCEPTNONCOREPINS`.
    pub except_non_core_pins: bool,
}

/// `LEF58_CUTCLASS`: `CUTCLASS className WIDTH viaWidth [LENGTH viaLength] [CUTS numCut] ;`.
#[derive(Debug, Clone, PartialEq)]
pub struct CutClass {
    /// The class name, unique on its layer.
    pub name: String,
    /// The cut width.
    pub width: f64,
    /// The cut length; the reference parser takes the width when it is absent.
    pub length: Option<f64>,
    /// `CUTS`: the cuts the class stands for.
    pub cuts: Option<u32>,
}

/// The edge of a cut class in a cut spacing table: `SIDE` or `END`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CutEdge {
    /// `SIDE`.
    Side,
    /// `END`.
    End,
}

/// A cut class in a cut spacing table: its index in the cut classes of a layer and the edge.
/// The layer is the layer of the table, except for the rows and the second class of a pair of
/// a table with a `LAYER` clause: those are classes of that second layer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CutClassRef {
    /// The index into [`crate::route_model::LayerRules::cut_classes`] of the layer, or
    /// [`CutClassRef::ALL`].
    pub class: u32,
    /// `SIDE` or `END`.
    pub edge: Option<CutEdge>,
}

impl CutClassRef {
    /// `ALL`: every cut of a layer that has no cut class, in a table with a `LAYER`.
    pub const ALL: u32 = u32::MAX;
}

/// Which pairs of cuts a cut spacing table is for: `SAMENET`, `SAMEMETAL` or `SAMEVIA`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CutSameKind {
    /// `SAMENET`.
    Net,
    /// `SAMEMETAL`.
    Metal,
    /// `SAMEVIA`.
    Via,
}

/// `LAYER secondLayerName [NOSTACK] [NONZEROENCLOSURE | EXCEPTENCLOSURE exceptEnclosure
/// [ABOVE | BELOW]]` of a cut spacing table. The rows of the
/// table and the second class of each `class1 TO class2` pair name classes of the second layer;
/// the columns and the first class of a pair name classes of the layer of the table.
#[derive(Debug, Clone, PartialEq)]
pub struct CutTableLayer {
    /// The second cut layer.
    pub layer: String,
    /// `NOSTACK`.
    pub no_stack: bool,
    /// `NONZEROENCLOSURE`.
    pub non_zero_enclosure: bool,
    /// `EXCEPTENCLOSURE`.
    pub except_enclosure: Option<CutExceptEnclosure>,
}

/// `EXCEPTENCLOSURE exceptEnclosure [ABOVE | BELOW]` of a cut spacing table with `LAYER`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CutExceptEnclosure {
    /// The overhang that every side of a cut must be above for the spacing to hold, in microns,
    /// 0 or more.
    pub enclosure: f64,
    /// `ABOVE` or `BELOW`: the metal the overhang is measured on; the metal above without one.
    pub side: Option<EnclosureSide>,
}

/// `LEF58_SPACING` with `ADJACENTCUTS` on a cut layer: `SPACING cutSpacing [CENTERTOCENTER]
/// ADJACENTCUTS {2|3|4} WITHIN cutWithin [EXCEPTSAMEPGNET] [ENCLOSURE ...] [CUTCLASS className
/// [TO ALL]] [PRL prl [HORIZONTAL | VERTICAL]] ;`. Lengths are in microns, 0 or more.
#[derive(Debug, Clone, PartialEq)]
pub struct AdjacentCuts {
    /// `cutSpacing`.
    pub spacing: f64,
    /// `CENTERTOCENTER`.
    pub center_to_center: bool,
    /// The number of adjacent cuts: 2, 3 or 4.
    pub cuts: u8,
    /// `WITHIN cutWithin`.
    pub within: f64,
    /// `EXCEPTSAMEPGNET`.
    pub except_same_pg: bool,
    /// `ENCLOSURE`.
    pub enclosure: Option<AdjacentEnclosure>,
    /// `CUTCLASS className`: the index into the cut classes of the layer.
    pub cut_class: Option<u32>,
    /// `TO ALL` of `CUTCLASS`.
    pub to_all: bool,
    /// `PRL`.
    pub prl: Option<AdjacentPrl>,
}

/// `ENCLOSURE [ABOVE|BELOW] enclosure [ANYCUT] [EXCEPTSAMEMETAL] [METALMASK n] [METALWIDTH w]`
/// of an adjacent cut rule.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AdjacentEnclosure {
    /// `ABOVE` or `BELOW`: both metals without one.
    pub side: Option<EnclosureSide>,
    /// The overhang, 0 or more.
    pub enclosure: f64,
    /// `ANYCUT`.
    pub any_cut: bool,
    /// `EXCEPTSAMEMETAL`.
    pub except_same_metal: bool,
    /// `METALMASK`.
    pub mask: Option<u32>,
    /// `METALWIDTH`.
    pub width: Option<f64>,
}

/// `PRL prl [HORIZONTAL | VERTICAL]` of an adjacent cut rule.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AdjacentPrl {
    /// The parallel run length; it may be negative.
    pub prl: f64,
    /// `HORIZONTAL` (true) or `VERTICAL` (false).
    pub horizontal: Option<bool>,
}

/// `PRL prl [HORIZONTAL | VERTICAL] [MAXXY] {class1 TO class2 prl}...` of a cut spacing table.
#[derive(Debug, Clone, PartialEq)]
pub struct CutTablePrl {
    /// The parallel run length.
    pub prl: f64,
    /// `HORIZONTAL` (`Some(true)`) or `VERTICAL` (`Some(false)`).
    pub horizontal: Option<bool>,
    /// `MAXXY`.
    pub max_xy: bool,
    /// The pairs with their own run length.
    pub pairs: Vec<(CutClassRef, CutClassRef, f64)>,
}

/// One entry of a cut spacing table: the two spacings of a pair of classes. `None` is `-`: the
/// entry has no value of its own and the table's `DEFAULT` applies (no spacing without one).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CutTableEntry {
    /// The first spacing.
    pub spacing1: Option<f64>,
    /// The second spacing.
    pub spacing2: Option<f64>,
}

/// A routing-layer `LEF58_SPACINGTABLE` (LEF/DEF 5.8 of November 2024, pp. 835 to 849; 6.0
/// the same, as `LEF_CDN_SPACINGTABLE`): a `PARALLELRUNLENGTH`, `TWOWIDTHS` or
/// `DIRECTIONALSPANLENGTH` table. It is kept apart from the classic `SPACINGTABLE` statements
/// of [`crate::LayerRules::spacing_tables`]. A layer can have several tables, and
/// classic ones beside them. The reference gives no order between them, so each is a
/// requirement of its own: a pair of shapes that several tables cover needs the largest of
/// their spacings, apart from the allowances of a span length table. The mask fields are
/// stored as written and not interpreted. Comparisons with a table threshold are strict
/// (`greater than`).
///
/// A negative run length asks for the spacing in the `MAXXY` style: the edges are extended by
/// its absolute value, and no neighbour may be inside that window at a distance below the
/// spacing.
#[derive(Debug, Clone, PartialEq)]
pub struct RoutingSpacingTable {
    /// `WRONGDIRECTION`: the table is for the edges that run across the preferred direction of
    /// the layer (`DIRECTION`), so it gives the spacing measured along that direction. For a
    /// span length table the one without it is for the other edges only, and the reference
    /// asks for both. For the two forms by width the reference does not say whether a table
    /// without it (a classic `SPACINGTABLE` or one of these) also covers those edges.
    pub wrong_direction: bool,
    /// `SAMEMASK`: only between shapes of one mask.
    pub same_mask: bool,
    /// `EXCEPTEOL eolWidth`: the table does not apply to an end-of-line edge narrower than
    /// this (strictly); the end-of-line rules apply to it. A row of a span length table can
    /// say otherwise ([`SpanLengthRow::eol`]).
    pub except_eol: Option<f64>,
    /// The form of the table.
    pub kind: RoutingTableKind,
}

/// The form of a [`RoutingSpacingTable`].
#[derive(Debug, Clone, PartialEq)]
pub enum RoutingTableKind {
    /// `PARALLELRUNLENGTH {length}... {WIDTH width [EXCEPTWITHIN low high] {spacing}...}...`,
    /// read like the classic table: the last row whose width is below the larger width of the
    /// two shapes (the first row when none is) and the last column whose length is below their
    /// parallel run length (the first column when none is). The reference adds, for a layer
    /// with a `WRONGDIRECTION` table of this form, that the second and later columns of both
    /// tables need the wide edge to be longer than the default wrong direction minimum width
    /// (the right way minimum width without one); a shorter edge takes the first column
    /// (p. 849). The library does not store that condition: it follows from the tables.
    ParallelRunLength {
        /// The parallel run lengths, one per column, ascending; a length may be negative.
        lengths: Vec<f64>,
        /// The widths, one per row, ascending.
        widths: Vec<f64>,
        /// The spacings, row by row: `widths.len() * lengths.len()` values, not decreasing
        /// along a row. The order down a column is not checked (the reference does not clearly
        /// ask for one), so a query must not assume it.
        spacing: Vec<f64>,
        /// `EXCEPTWITHIN low high` of each row, one entry per width: a neighbour of the wide
        /// shape at a distance of at least `low` and below `high` is ignored, as if it did
        /// not exist. The reference applies it only when both values are below the spacing.
        except_within: Vec<Option<(f64, f64)>>,
    },
    /// `TWOWIDTHS [MASK maskNum] {WIDTH width [PRL runLength] {spacing}...}...`, read like the
    /// classic table: row `i` is for the width of one shape, column `j` for the width of the
    /// other, each the last whose width is exceeded and whose run length, if it has one, is
    /// exceeded by the parallel run length.
    TwoWidths {
        /// `MASK maskNum`: the table applies only between two shapes of this mask, also with
        /// a shape of any mask between them.
        mask: Option<u32>,
        /// The rows; each has one spacing per row. Widths, and the run lengths of the rows
        /// that have one, are ascending. Spacings that decrease along a row or down a column
        /// are kept as written (`LEF0017`).
        rows: Vec<TwoWidthsRow>,
    },
    /// `DIRECTIONALSPANLENGTH ...`.
    DirectionalSpanLength(SpanLengthTable),
}

/// `DIRECTIONALSPANLENGTH [EXACTSPANLENGTHSPACING ...]... PRL {prl}... {SPANLENGTH ...}...`
/// (pp. 835 to 839). The span length is the extent of a shape in one direction, not its width
/// (the smaller extent); the reference section does not define it further. Each of the two
/// shapes picks the last row whose span length its own span length exceeds, both at the last
/// column whose run length the parallel run length exceeds, and the larger of the two entries
/// is the required spacing. A parallel run length of at most the first `prl` is outside the
/// table. An entry of 0 means that the table asks for nothing from that shape, and the
/// requirement of the other shape is then not checked either.
#[derive(Debug, Clone, PartialEq)]
pub struct SpanLengthTable {
    /// The `EXACTSPANLENGTHSPACING` clauses, in file order.
    pub exact_span_lengths: Vec<ExactSpanLength>,
    /// `PRL`: the run lengths, one per column, ascending; a value may be negative.
    pub prl: Vec<f64>,
    /// The `SPANLENGTH` rows, ascending in span length.
    pub rows: Vec<SpanLengthRow>,
}

/// `EXACTSPANLENGTHSPACING spanLength1 TO spanLength2 [PRL prl] {exactSpacing}...`: also
/// allowed, besides the table, are exactly these spacings between a shape with span length
/// exactly `from` and one with span length exactly `to`. It only relaxes the table.
#[derive(Debug, Clone, PartialEq)]
pub struct ExactSpanLength {
    /// `spanLength1`.
    pub from: f64,
    /// `spanLength2`.
    pub to: f64,
    /// `PRL`: the parallel run length must be greater than this, or than 0 without it.
    pub prl: Option<f64>,
    /// The allowed spacings.
    pub spacing: Vec<f64>,
}

/// One `SPANLENGTH` row. A row covers span lengths above its own and up to (including) that of
/// the next row.
#[derive(Debug, Clone, PartialEq)]
pub struct SpanLengthRow {
    /// The span length.
    pub span_length: f64,
    /// `EXACTSPACING` or `SPACINGTOMINSPAN`. It only relaxes the table.
    pub allowance: Option<SpanAllowance>,
    /// `EXACTSELFSPACING`: two shapes of this row may also be exactly this far apart. It only
    /// relaxes the table.
    pub exact_self: Option<f64>,
    /// `NOEXCEPTEOL` or `EOLSPACING`.
    pub eol: Option<SpanRowEol>,
    /// The spacings, one per column, not decreasing along the row.
    pub spacing: Vec<f64>,
}

/// The allowance of a `SPANLENGTH` row against a neighbour whose span length is in the first
/// row (above the first span length and up to the second).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SpanAllowance {
    /// `EXACTSPACING`: a spacing of exactly this value is no violation.
    Exact(f64),
    /// `SPACINGTOMINSPAN`: a spacing of at least this value is no violation, and the
    /// requirement of the neighbour is not checked. It does not override an entry of 0.
    ToMinSpan(f64),
}

/// What a `SPANLENGTH` row says about the `EXCEPTEOL` of its table.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SpanRowEol {
    /// `NOEXCEPTEOL`: `EXCEPTEOL` does not apply to the row, so the row covers those edges.
    NoExceptEol,
    /// `EOLSPACING`: this spacing applies where `EXCEPTEOL` holds.
    Spacing(f64),
}

/// `LEF58_SPACINGTABLE` of a cut layer: `SPACINGTABLE [DEFAULT defaultCutSpacing]
/// [SAMENET | SAMEMETAL | SAMEVIA] [LAYER ...] [CENTERTOCENTER ...] [CENTERANDEDGE ...]
/// [PRL ...] CUTCLASS {class [SIDE | END]}... {class [SIDE | END] {- | spacing}{- | spacing}...}...
/// ;`.
#[derive(Debug, Clone, PartialEq)]
pub struct CutSpacingTable {
    /// `DEFAULT`.
    pub default: Option<f64>,
    /// `SAMENET`, `SAMEMETAL` or `SAMEVIA`.
    pub same: Option<CutSameKind>,
    /// `SAMEMASK`: only between cuts of one mask.
    pub same_mask: bool,
    /// `LAYER`: a table between this cut layer and another.
    pub layer: Option<CutTableLayer>,
    /// `CENTERTOCENTER` pairs.
    pub center_to_center: Vec<(CutClassRef, CutClassRef)>,
    /// `CENTERANDEDGE`: `NOPRL` and the pairs.
    pub center_and_edge: Option<(bool, Vec<(CutClassRef, CutClassRef)>)>,
    /// `PRL`.
    pub prl: Option<CutTablePrl>,
    /// The column classes.
    pub cols: Vec<CutClassRef>,
    /// The row classes.
    pub rows: Vec<CutClassRef>,
    /// The entries, row by row: `rows.len() * cols.len()`.
    pub entries: Vec<CutTableEntry>,
}

impl CutSpacingTable {
    /// The entry at `(row, col)`, or `None` if out of range.
    #[must_use]
    pub fn entry(&self, row: usize, col: usize) -> Option<CutTableEntry> {
        if row >= self.rows.len() || col >= self.cols.len() {
            return None;
        }
        self.entries
            .get(row.checked_mul(self.cols.len())?.checked_add(col)?)
            .copied()
    }
}

/// `LEF58_ENCLOSURE` on a cut layer: `ENCLOSURE [CUTCLASS class] [ABOVE | BELOW] {EOL ...
/// | overhang1 overhang2 | END overhang1 SIDE overhang2} [WIDTH ...] ;`.
#[derive(Debug, Clone, PartialEq)]
pub struct CutEnclosure {
    /// `CUTCLASS`: the index into the layer's cut classes.
    pub cut_class: Option<u32>,
    /// `ABOVE` or `BELOW`; `None` for both.
    pub side: Option<EnclosureSide>,
    /// The form and its overhangs.
    pub kind: CutEnclosureKind,
    /// `WIDTH minWidth [EXCEPTEXTRACUT cutWithin [PRL | NOSHAREDEDGE]]`.
    pub width: Option<CutEnclosureWidth>,
}

/// The form of a cut enclosure rule.
#[derive(Debug, Clone, PartialEq)]
pub enum CutEnclosureKind {
    /// `overhang1 overhang2`: on two opposite sides and on the other two.
    Plain {
        /// The first overhang.
        overhang1: f64,
        /// The second overhang.
        overhang2: f64,
    },
    /// `END overhang1 SIDE overhang2`.
    EndSide {
        /// The overhang at the ends of the cut.
        end: f64,
        /// The overhang at the sides of the cut.
        side: f64,
    },
    /// `EOL eolWidth [MINLENGTH minLength] [EOLONLY] [SHORTEDGEONEOL] overhang1 overhang2`.
    Eol {
        /// The end-of-line width.
        eol_width: f64,
        /// `MINLENGTH`.
        min_length: Option<f64>,
        /// `EOLONLY`.
        eol_only: bool,
        /// `SHORTEDGEONEOL`.
        short_edge_on_eol: bool,
        /// The overhang at the end of line.
        overhang1: f64,
        /// The overhang at the sides.
        overhang2: f64,
    },
}

/// `WIDTH minWidth [EXCEPTEXTRACUT cutWithin [PRL | NOSHAREDEDGE]]` of a cut enclosure rule.
#[derive(Debug, Clone, PartialEq)]
pub struct CutEnclosureWidth {
    /// The wire width from which the rule applies.
    pub width: f64,
    /// `EXCEPTEXTRACUT cutWithin`.
    pub except_extra_cut: Option<f64>,
    /// `PRL` (`Some(true)`) or `NOSHAREDEDGE` (`Some(false)`).
    pub prl: Option<bool>,
}

/// The antenna rules of one oxide model on a layer (LEF/DEF 6.0 p108, Layer (Cut); p333, Layer
/// (Routing)). Values are ratios, factors or square microns.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct AntennaRules {
    /// The oxide model, 1 to 32 (`ANTENNAMODEL OXIDEn`).
    pub oxide: u8,
    /// `ANTENNAAREARATIO`.
    pub area_ratio: Option<f64>,
    /// `ANTENNADIFFAREARATIO`.
    pub diff_area_ratio: Option<AntennaRatio>,
    /// `ANTENNACUMAREARATIO`.
    pub cum_area_ratio: Option<f64>,
    /// `ANTENNACUMDIFFAREARATIO`.
    pub cum_diff_area_ratio: Option<AntennaRatio>,
    /// `ANTENNAAREAFACTOR`.
    pub area_factor: Option<AntennaFactor>,
    /// `ANTENNASIDEAREARATIO`.
    pub side_area_ratio: Option<f64>,
    /// `ANTENNADIFFSIDEAREARATIO`.
    pub diff_side_area_ratio: Option<AntennaRatio>,
    /// `ANTENNACUMSIDEAREARATIO`.
    pub cum_side_area_ratio: Option<f64>,
    /// `ANTENNACUMDIFFSIDEAREARATIO`.
    pub cum_diff_side_area_ratio: Option<AntennaRatio>,
    /// `ANTENNASIDEAREAFACTOR`.
    pub side_area_factor: Option<AntennaFactor>,
    /// `ANTENNACUMROUTINGPLUSCUT`.
    pub cum_routing_plus_cut: bool,
    /// `ANTENNAGATEPLUSDIFF`.
    pub gate_plus_diff: Option<f64>,
    /// `ANTENNAAREAMINUSDIFF`.
    pub area_minus_diff: Option<f64>,
    /// `ANTENNAAREADIFFREDUCEPWL`: (diffusion area, factor) points.
    pub area_diff_reduce_pwl: Option<Vec<(f64, f64)>>,
}

/// An antenna ratio: one value or a piecewise linear table of (diffusion area, ratio) points.
#[derive(Debug, Clone, PartialEq)]
pub enum AntennaRatio {
    /// One value.
    Value(f64),
    /// `PWL ( ( d1 r1 ) ( d2 r2 ) ... )`.
    Pwl(Vec<(f64, f64)>),
}

/// `ANTENNAAREAFACTOR value [DIFFUSEONLY]` or the side area form.
#[derive(Debug, Clone, PartialEq)]
pub struct AntennaFactor {
    /// The factor.
    pub value: f64,
    /// `DIFFUSEONLY`.
    pub diffuse_only: bool,
}

/// The antenna data of a macro pin (LEF/DEF 6.0 p64 to p67, Macro Pin Statement). Areas are
/// square microns. The partial metal, partial cut and diffusion areas do not depend on the
/// oxide model; the gate area and the cumulative ratios do, so they are kept per model.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct PinAntenna {
    /// `ANTENNADIFFAREA`.
    pub diff_area: Vec<LayerArea>,
    /// `ANTENNAPARTIALMETALAREA`.
    pub partial_metal_area: Vec<LayerArea>,
    /// `ANTENNAPARTIALMETALSIDEAREA`.
    pub partial_metal_side_area: Vec<LayerArea>,
    /// `ANTENNAPARTIALCUTAREA`.
    pub partial_cut_area: Vec<LayerArea>,
    /// The statements that follow an `ANTENNAMODEL`, one entry per oxide model in order of
    /// first use.
    pub models: Vec<PinAntennaModel>,
}

/// An area on one layer, or on all layers (`layer` is `None`).
#[derive(Debug, Clone, PartialEq)]
pub struct LayerArea {
    /// `LAYER layerName`; `None` when the statement has none.
    pub layer: Option<String>,
    /// The area in square microns.
    pub area_um2: f64,
}

/// A cumulative area ratio on one layer.
#[derive(Debug, Clone, PartialEq)]
pub struct LayerRatio {
    /// `LAYER layerName`.
    pub layer: String,
    /// The ratio.
    pub ratio: f64,
}

/// The pin antenna statements of one oxide model.
#[derive(Debug, Clone, PartialEq)]
pub struct PinAntennaModel {
    /// The oxide model (`ANTENNAMODEL OXIDEn`).
    pub oxide: u8,
    /// `ANTENNAGATEAREA`.
    pub gate_area: Vec<LayerArea>,
    /// `ANTENNAMAXAREACAR`.
    pub max_area_car: Vec<LayerRatio>,
    /// `ANTENNAMAXSIDEAREACAR`.
    pub max_side_area_car: Vec<LayerRatio>,
    /// `ANTENNAMAXCUTCAR`.
    pub max_cut_car: Vec<LayerRatio>,
}

impl PinAntennaModel {
    /// A model without statements.
    #[must_use]
    pub fn new(oxide: u8) -> Self {
        Self {
            oxide,
            gate_area: Vec::new(),
            max_area_car: Vec::new(),
            max_side_area_car: Vec::new(),
            max_cut_car: Vec::new(),
        }
    }
}

/// Sets `item` in `list`: a statement for the same layer replaces the earlier one (the last
/// value of an `ANTENNA` statement given twice wins, LEF/DEF 6.0 p66).
fn put<T>(list: &mut Vec<T>, item: T, same: impl Fn(&T, &T) -> bool) {
    if let Some(old) = list.iter_mut().find(|o| same(o, &item)) {
        *old = item;
    } else {
        list.push(item);
    }
}

impl PinAntenna {
    /// True when no statement was given.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.diff_area.is_empty()
            && self.partial_metal_area.is_empty()
            && self.partial_metal_side_area.is_empty()
            && self.partial_cut_area.is_empty()
            && self.models.is_empty()
    }

    /// The entry of an oxide model, made when it is not there yet.
    pub fn model_mut(&mut self, oxide: u8) -> &mut PinAntennaModel {
        let i = if let Some(i) = self.models.iter().position(|m| m.oxide == oxide) {
            i
        } else {
            self.models.push(PinAntennaModel::new(oxide));
            self.models.len() - 1
        };
        &mut self.models[i]
    }

    /// Sets one area statement: the later value for a layer wins.
    pub fn set_area(list: &mut Vec<LayerArea>, item: LayerArea) {
        put(list, item, |a, b| a.layer == b.layer);
    }

    /// Sets one ratio statement: the later value for a layer wins.
    pub fn set_ratio(list: &mut Vec<LayerRatio>, item: LayerRatio) {
        put(list, item, |a, b| a.layer == b.layer);
    }

    /// Adds the statements of `other` after those of `self`; for the same layer the later value
    /// wins.
    pub fn merge(&mut self, other: Self) {
        for a in other.diff_area {
            Self::set_area(&mut self.diff_area, a);
        }
        for a in other.partial_metal_area {
            Self::set_area(&mut self.partial_metal_area, a);
        }
        for a in other.partial_metal_side_area {
            Self::set_area(&mut self.partial_metal_side_area, a);
        }
        for a in other.partial_cut_area {
            Self::set_area(&mut self.partial_cut_area, a);
        }
        for m in other.models {
            let into = self.model_mut(m.oxide);
            for a in m.gate_area {
                Self::set_area(&mut into.gate_area, a);
            }
            for a in m.max_area_car {
                Self::set_ratio(&mut into.max_area_car, a);
            }
            for a in m.max_side_area_car {
                Self::set_ratio(&mut into.max_side_area_car, a);
            }
            for a in m.max_cut_car {
                Self::set_ratio(&mut into.max_cut_car, a);
            }
        }
    }
}

/// A non-default routing rule (LEF/DEF 6.0 p76, Nondefault Rule).
#[derive(Debug, Clone, PartialEq)]
pub struct NonDefaultRule {
    /// The rule name.
    pub name: String,
    /// `HARDSPACING`: spacing beyond the layer rules is a hard rule.
    pub hard_spacing: bool,
    /// The `LAYER` blocks, in file order.
    pub layers: Vec<NdrLayer>,
    /// `USEVIA` names, in file order.
    pub use_vias: Vec<String>,
    /// `USEVIARULE` names, in file order.
    pub use_via_rules: Vec<String>,
    /// `MINCUTS cutLayerName numCuts`, in file order.
    pub min_cuts: Vec<(String, u32)>,
}

/// One `LAYER` block of a non-default rule.
#[derive(Debug, Clone, PartialEq)]
pub struct NdrLayer {
    /// The routing layer.
    pub layer: String,
    /// `WIDTH`.
    pub width: f64,
    /// `SPACING`.
    pub spacing: Option<f64>,
    /// `WIREEXTENSION`.
    pub wire_extension: Option<f64>,
}
