//! The layer rules beyond the classic spacing, width and enclosure statements: the `LEF58_*`
//! property rules, `MINSIZE`, `MINIMUMCUT`, the antenna rules and the non-default rules.
//!
//! Like [`super::route::LayerRules`], the types are generic over the length type `L` (microns
//! as `f64` in the LEF reader, DBU in the compiled library) and, where a rule names a layer,
//! over the layer reference `N`. A cut class is named by its index into
//! [`super::route::LayerRules::cut_classes`] of the same layer, in the reader and in the
//! library, so a query never compares names. Ratios, areas and antenna tables are `f64` in both.
//!
//! The rule checker reads these types in place: a cheap query (the spacing an end of line
//! needs, the cut spacing of two cut classes) and a full check walk the same vectors, and
//! nothing is copied into a second form. `Library::validate` checks the shapes the queries
//! rely on (see the design page "Routing rule data").

use sc_core::geom::Dbu;
use sc_core::id::LayerId;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::route::EnclosureSide;

/// `LEF58_SPACING` with `ENDOFLINE` on a routing layer: the end-of-line spacing rule.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq)]
pub struct EolSpacing<L = Dbu> {
    /// The spacing an end of line needs (`SPACING eolSpace`).
    pub space: L,
    /// An edge shorter than this is an end of line (`ENDOFLINE eolWidth`).
    pub eol_width: L,
    /// `EXACTWIDTH`: only an edge of exactly `eol_width` is an end of line.
    pub exact_width: bool,
    /// `WRONGDIRSPACING wrongDirSpace`: the spacing in the non-preferred direction.
    pub wrong_dir_space: Option<L>,
    /// `OPPOSITEWIDTH oppositeWidth`.
    pub opposite_width: Option<L>,
    /// `WITHIN eolWithin`: how far beside the line end the rule looks.
    pub within: L,
    /// The second value after `WITHIN`: the distance in the non-preferred direction.
    pub wrong_dir_within: Option<L>,
    /// `SAMEMASK`.
    pub same_mask: bool,
    /// `ENDPRLSPACING endPrlSpace PRL endPrl`: spacing and parallel run length.
    pub end_prl: Option<(L, L)>,
    /// `ENDTOEND ...`: the spacing between two line ends.
    pub end_to_end: Option<EolEndToEnd<L>>,
    /// `MAXLENGTH` or `MINLENGTH`.
    pub length: Option<EolLength<L>>,
    /// `PARALLELEDGE ...`.
    pub parallel_edge: Option<EolParallelEdge<L>>,
    /// `ENCLOSECUT ...`.
    pub enclose_cut: Option<EolEncloseCut<L>>,
}

/// `ENDTOEND endToEndSpace [oneCutSpace twoCutSpace] [EXTENSION ext [wrongDirExt]]
/// [OTHERENDWIDTH w]`.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq)]
pub struct EolEndToEnd<L = Dbu> {
    /// The end-to-end spacing.
    pub space: L,
    /// The spacings for one and for two cuts.
    pub cut_space: Option<(L, L)>,
    /// `EXTENSION`: the extension and the one in the non-preferred direction.
    pub extension: Option<(L, Option<L>)>,
    /// `OTHERENDWIDTH`.
    pub other_end_width: Option<L>,
}

/// `MAXLENGTH maxLength` or `MINLENGTH minLength [TWOSIDES]` of an end-of-line rule.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq)]
pub enum EolLength<L = Dbu> {
    /// `MAXLENGTH`.
    Max(L),
    /// `MINLENGTH`.
    Min {
        /// The length.
        length: L,
        /// `TWOSIDES`.
        two_sides: bool,
    },
}

/// `PARALLELEDGE [SUBTRACTEOLWIDTH] parSpace WITHIN parWithin [PRL prl] [MINLENGTH len]
/// [TWOEDGES] [SAMEMETAL] [NONEOLCORNERONLY] [PARALLELSAMEMASK]`.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "one flag per keyword of the clause"
)]
pub struct EolParallelEdge<L = Dbu> {
    /// `SUBTRACTEOLWIDTH`.
    pub subtract_eol_width: bool,
    /// The parallel edge spacing.
    pub space: L,
    /// The parallel edge distance.
    pub within: L,
    /// `PRL`.
    pub prl: Option<L>,
    /// `MINLENGTH`.
    pub min_length: Option<L>,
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
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq)]
pub struct EolEncloseCut<L = Dbu> {
    /// `ABOVE` or `BELOW`; `None` for both.
    pub side: Option<EnclosureSide>,
    /// The enclosure distance.
    pub within: L,
    /// The cut to metal spacing.
    pub cut_spacing: L,
    /// `ALLCUTS`.
    pub all_cuts: bool,
}

/// `LEF58_EOLKEEPOUT`: `EOLKEEPOUT eolWidth EXTENSION backwardExt sideExt forwardExt
/// [EXCEPTWITHIN low high] [CORNERONLY]`.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq)]
pub struct EolKeepOut<L = Dbu> {
    /// An edge shorter than this is an end of line.
    pub eol_width: L,
    /// The keep-out region behind the line end.
    pub backward: L,
    /// The keep-out region beside the line end.
    pub side: L,
    /// The keep-out region beyond the line end.
    pub forward: L,
    /// `EXCEPTWITHIN low high`.
    pub except_within: Option<(L, L)>,
    /// `CORNERONLY`: only the corners of the region count.
    pub corner_only: bool,
}

/// `LEF58_CORNERSPACING`: `CORNERSPACING {CONVEXCORNER ... | CONCAVECORNER ...}
/// [EXCEPTSAMENET | EXCEPTSAMEMETAL] {WIDTH width SPACING spacing [spacing2]}... ;`.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq)]
pub struct CornerSpacing<L = Dbu> {
    /// The corner kind and its clauses.
    pub corner: CornerKind<L>,
    /// `EXCEPTSAMENET` or `EXCEPTSAMEMETAL`.
    pub except_same: Option<ExceptSame>,
    /// The `WIDTH` rows, in file order, widths ascending (`Library::validate` checks it).
    pub rows: Vec<CornerSpacingRow<L>>,
}

/// The corner of a corner spacing rule.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq)]
pub enum CornerKind<L = Dbu> {
    /// `CONVEXCORNER [SAMEMASK] [CORNERONLY within | CORNERTOCORNER] [EXCEPTEOL ...]`.
    Convex {
        /// `SAMEMASK`.
        same_mask: bool,
        /// `CORNERONLY within` or `CORNERTOCORNER`.
        only: Option<ConvexOnly<L>>,
        /// `EXCEPTEOL eolWidth [EXCEPTJOGLENGTH ...]`.
        except_eol: Option<ExceptEol<L>>,
    },
    /// `CONCAVECORNER [MINLENGTH minLength [EXCEPTNOTCH [notchLength]]]`.
    Concave {
        /// `MINLENGTH`.
        min_length: Option<L>,
        /// `EXCEPTNOTCH`, with its length when given.
        except_notch: Option<Option<L>>,
    },
}

/// `CORNERONLY within` or `CORNERTOCORNER`.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq)]
pub enum ConvexOnly<L = Dbu> {
    /// `CORNERONLY within`.
    CornerOnly(L),
    /// `CORNERTOCORNER`.
    CornerToCorner,
}

/// `EXCEPTEOL eolWidth [EXCEPTJOGLENGTH length [EDGELENGTH edgeLength] [INCLUDELSHAPE]]`.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq)]
pub struct ExceptEol<L = Dbu> {
    /// The end-of-line width.
    pub eol_width: L,
    /// `EXCEPTJOGLENGTH length`.
    pub jog_length: Option<L>,
    /// `EDGELENGTH edgeLength`.
    pub edge_length: Option<L>,
    /// `INCLUDELSHAPE`.
    pub include_l_shape: bool,
}

/// `EXCEPTSAMENET` or `EXCEPTSAMEMETAL`.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExceptSame {
    /// `EXCEPTSAMENET`.
    Net,
    /// `EXCEPTSAMEMETAL`.
    Metal,
}

/// `WIDTH width SPACING spacing [spacing2]` of a corner spacing rule.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq)]
pub struct CornerSpacingRow<L = Dbu> {
    /// The width from which the row applies.
    pub width: L,
    /// The spacing.
    pub spacing: L,
    /// The second spacing, as written. The reference parser takes `spacing` when it is
    /// absent; the library keeps `None`.
    pub spacing2: Option<L>,
}

/// `LEF58_WIDTHTABLE`: `WIDTHTABLE {width}... [WRONGDIRECTION] [ORTHOGONAL] ;` (LEF/DEF 5.8
/// p374).
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq)]
pub struct WidthTable<L = Dbu> {
    /// The legal widths, ascending (`Library::validate` checks it). Every width is exact
    /// except the last, which is a lower bound.
    pub widths: Vec<L>,
    /// `WRONGDIRECTION`: the widths of wires in the non-preferred direction.
    pub wrong_direction: bool,
    /// `ORTHOGONAL`: the width between two inside corners must reach the first width.
    pub orthogonal: bool,
}

/// `LEF58_PITCH`: `PITCH pitch [pitchY] [FIRSTLASTPITCH firstLastPitch] ;`.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq)]
pub struct Pitch<L = Dbu> {
    /// The pitch, or the x pitch when `pitch_y` is given.
    pub pitch: L,
    /// The y pitch.
    pub pitch_y: Option<L>,
    /// `FIRSTLASTPITCH`: the pitch of the first and the last track.
    pub first_last: Option<L>,
}

/// `MINSIZE minWidth minLength` (LEF/DEF 6.0 p349): one pair of the statement.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq)]
pub struct MinSize<L = Dbu> {
    /// The width.
    pub width: L,
    /// The length.
    pub length: L,
}

/// `MINIMUMCUT numCuts WIDTH width [WITHIN cutDistance] [FROMABOVE | FROMBELOW] [LENGTH
/// length WITHIN distance]` (LEF/DEF 6.0 p332).
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq)]
pub struct MinimumCut<L = Dbu> {
    /// The cuts a via needs.
    pub cuts: u32,
    /// The wire width above which the rule applies.
    pub width: L,
    /// `WITHIN cutDistance`.
    pub within: Option<L>,
    /// `FROMABOVE` or `FROMBELOW`; `None` for both.
    pub from: Option<EnclosureSide>,
    /// `LENGTH length WITHIN distance`.
    pub length: Option<(L, L)>,
}

/// `LEF58_RIGHTWAYONGRIDONLY`: `RIGHTWAYONGRIDONLY [CHECKMASK] ;`.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, Copy, PartialEq, Eq)]
pub struct RightWayOnGridOnly {
    /// `CHECKMASK`.
    pub check_mask: bool,
}

/// `LEF58_RECTONLY`: `RECTONLY [EXCEPTNONCOREPINS] ;`.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, Copy, PartialEq, Eq)]
pub struct RectOnly {
    /// `EXCEPTNONCOREPINS`.
    pub except_non_core_pins: bool,
}

/// `LEF58_CUTCLASS`: `CUTCLASS className WIDTH viaWidth [LENGTH viaLength] [CUTS numCut] ;`.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq)]
pub struct CutClass<L = Dbu> {
    /// The class name, unique on its layer.
    pub name: String,
    /// The cut width.
    pub width: L,
    /// The cut length; the reference parser takes the width when it is absent.
    pub length: Option<L>,
    /// `CUTS`: the cuts the class stands for.
    pub cuts: Option<u32>,
}

/// The edge of a cut class in a cut spacing table: `SIDE` or `END`.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, Copy, PartialEq, Eq)]
pub enum CutEdge {
    /// `SIDE`.
    Side,
    /// `END`.
    End,
}

/// A cut class in a cut spacing table: its index in the layer's cut classes and the edge.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, Copy, PartialEq, Eq)]
pub struct CutClassRef {
    /// The index into [`super::route::LayerRules::cut_classes`].
    pub class: u32,
    /// `SIDE` or `END`.
    pub edge: Option<CutEdge>,
}

/// Which pairs of cuts a cut spacing table is for: `SAMENET`, `SAMEMETAL` or `SAMEVIA`.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, Copy, PartialEq, Eq)]
pub enum CutSameKind {
    /// `SAMENET`.
    Net,
    /// `SAMEMETAL`.
    Metal,
    /// `SAMEVIA`.
    Via,
}

/// `LAYER secondLayerName [NOSTACK] [NONZEROENCLOSURE]` of a cut spacing table.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq)]
pub struct CutTableLayer<N = LayerId> {
    /// The second cut layer.
    pub layer: N,
    /// `NOSTACK`.
    pub no_stack: bool,
    /// `NONZEROENCLOSURE`.
    pub non_zero_enclosure: bool,
}

/// `PRL prl [HORIZONTAL | VERTICAL] [MAXXY] {class1 TO class2 prl}...` of a cut spacing table.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq)]
pub struct CutTablePrl<L = Dbu> {
    /// The parallel run length.
    pub prl: L,
    /// `HORIZONTAL` (`Some(true)`) or `VERTICAL` (`Some(false)`).
    pub horizontal: Option<bool>,
    /// `MAXXY`.
    pub max_xy: bool,
    /// The pairs with their own run length.
    pub pairs: Vec<(CutClassRef, CutClassRef, L)>,
}

/// One entry of a cut spacing table: the two spacings of a pair of classes. `None` is `-`: the
/// entry has no value of its own and the table's `DEFAULT` applies (no spacing without one).
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, Copy, PartialEq, Eq)]
pub struct CutTableEntry<L = Dbu> {
    /// The first spacing.
    pub spacing1: Option<L>,
    /// The second spacing.
    pub spacing2: Option<L>,
}

/// `LEF58_SPACINGTABLE` of a cut layer: `SPACINGTABLE [DEFAULT defaultCutSpacing]
/// [SAMENET | SAMEMETAL | SAMEVIA] [LAYER ...] [CENTERTOCENTER ...] [CENTERANDEDGE ...]
/// [PRL ...] CUTCLASS {class [SIDE | END]}... {class [SIDE | END] {- | spacing}{- | spacing}...}...
/// ;`.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq)]
pub struct CutSpacingTable<L = Dbu, N = LayerId> {
    /// `DEFAULT`.
    pub default: Option<L>,
    /// `SAMENET`, `SAMEMETAL` or `SAMEVIA`.
    pub same: Option<CutSameKind>,
    /// `LAYER`: a table between this cut layer and another.
    pub layer: Option<CutTableLayer<N>>,
    /// `CENTERTOCENTER` pairs.
    pub center_to_center: Vec<(CutClassRef, CutClassRef)>,
    /// `CENTERANDEDGE`: `NOPRL` and the pairs.
    pub center_and_edge: Option<(bool, Vec<(CutClassRef, CutClassRef)>)>,
    /// `PRL`.
    pub prl: Option<CutTablePrl<L>>,
    /// The column classes.
    pub cols: Vec<CutClassRef>,
    /// The row classes.
    pub rows: Vec<CutClassRef>,
    /// The entries, row by row: `rows.len() * cols.len()` (`Library::validate` checks it).
    pub entries: Vec<CutTableEntry<L>>,
}

impl<L: Copy, N> CutSpacingTable<L, N> {
    /// The entry of a row and a column, or `None` out of range.
    #[must_use]
    pub fn entry(&self, row: usize, col: usize) -> Option<CutTableEntry<L>> {
        if col >= self.cols.len() {
            return None;
        }
        self.entries
            .get(row.checked_mul(self.cols.len())? + col)
            .copied()
    }
}

/// `LEF58_ENCLOSURE` of a cut layer: `ENCLOSURE [CUTCLASS className] [ABOVE | BELOW] {EOL ...
/// | overhang1 overhang2 | END overhang1 SIDE overhang2} [WIDTH ...] ;`.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq)]
pub struct CutEnclosure<L = Dbu> {
    /// `CUTCLASS`: the index into the layer's cut classes.
    pub cut_class: Option<u32>,
    /// `ABOVE` or `BELOW`; `None` for both.
    pub side: Option<EnclosureSide>,
    /// The form and its overhangs.
    pub kind: CutEnclosureKind<L>,
    /// `WIDTH minWidth [EXCEPTEXTRACUT cutWithin [PRL | NOSHAREDEDGE]]`.
    pub width: Option<CutEnclosureWidth<L>>,
}

/// The form of a cut enclosure rule.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq)]
pub enum CutEnclosureKind<L = Dbu> {
    /// `overhang1 overhang2`: on two opposite sides and on the other two.
    Plain {
        /// The first overhang.
        overhang1: L,
        /// The second overhang.
        overhang2: L,
    },
    /// `END overhang1 SIDE overhang2`.
    EndSide {
        /// The overhang at the ends of the cut.
        end: L,
        /// The overhang at the sides of the cut.
        side: L,
    },
    /// `EOL eolWidth [MINLENGTH minLength] [EOLONLY] [SHORTEDGEONEOL] overhang1 overhang2`.
    Eol {
        /// The end-of-line width.
        eol_width: L,
        /// `MINLENGTH`.
        min_length: Option<L>,
        /// `EOLONLY`.
        eol_only: bool,
        /// `SHORTEDGEONEOL`.
        short_edge_on_eol: bool,
        /// The overhang at the end of line.
        overhang1: L,
        /// The overhang at the sides.
        overhang2: L,
    },
}

/// `WIDTH minWidth [EXCEPTEXTRACUT cutWithin [PRL | NOSHAREDEDGE]]` of a cut enclosure rule.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq)]
pub struct CutEnclosureWidth<L = Dbu> {
    /// The wire width from which the rule applies.
    pub width: L,
    /// `EXCEPTEXTRACUT cutWithin`.
    pub except_extra_cut: Option<L>,
    /// `PRL` (`Some(true)`) or `NOSHAREDEDGE` (`Some(false)`).
    pub prl: Option<bool>,
}

/// The antenna rules of one oxide model on a layer (LEF/DEF 6.0 p108, Layer (Cut); p333, Layer
/// (Routing)). Values are ratios, factors or square microns.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq, Default)]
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
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq)]
pub enum AntennaRatio {
    /// One value.
    Value(f64),
    /// `PWL ( ( d1 r1 ) ( d2 r2 ) ... )`.
    Pwl(Vec<(f64, f64)>),
}

/// `ANTENNAAREAFACTOR value [DIFFUSEONLY]` or the side area form.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq)]
pub struct AntennaFactor {
    /// The factor.
    pub value: f64,
    /// `DIFFUSEONLY`.
    pub diffuse_only: bool,
}

impl AntennaRules {
    /// Every `f64` the rules hold, with a name for messages.
    #[must_use]
    pub fn reals(&self) -> Vec<(&'static str, f64)> {
        let mut out = Vec::new();
        let mut one = |name: &'static str, v: Option<f64>| out.extend(v.map(|v| (name, v)));
        one("ANTENNAAREARATIO", self.area_ratio);
        one("ANTENNACUMAREARATIO", self.cum_area_ratio);
        one("ANTENNASIDEAREARATIO", self.side_area_ratio);
        one("ANTENNACUMSIDEAREARATIO", self.cum_side_area_ratio);
        one("ANTENNAGATEPLUSDIFF", self.gate_plus_diff);
        one("ANTENNAAREAMINUSDIFF", self.area_minus_diff);
        one(
            "ANTENNAAREAFACTOR",
            self.area_factor.as_ref().map(|f| f.value),
        );
        one(
            "ANTENNASIDEAREAFACTOR",
            self.side_area_factor.as_ref().map(|f| f.value),
        );
        let ratios = [
            ("ANTENNADIFFAREARATIO", &self.diff_area_ratio),
            ("ANTENNACUMDIFFAREARATIO", &self.cum_diff_area_ratio),
            ("ANTENNADIFFSIDEAREARATIO", &self.diff_side_area_ratio),
            (
                "ANTENNACUMDIFFSIDEAREARATIO",
                &self.cum_diff_side_area_ratio,
            ),
        ];
        for (name, r) in ratios {
            match r {
                Some(AntennaRatio::Value(v)) => out.push((name, *v)),
                Some(AntennaRatio::Pwl(p)) => {
                    out.extend(p.iter().flat_map(|&(a, b)| [(name, a), (name, b)]));
                }
                None => {}
            }
        }
        if let Some(p) = &self.area_diff_reduce_pwl {
            out.extend(p.iter().flat_map(|&(a, b)| {
                [
                    ("ANTENNAAREADIFFREDUCEPWL", a),
                    ("ANTENNAAREADIFFREDUCEPWL", b),
                ]
            }));
        }
        out
    }

    /// The same rules with every `-0.0` written as `0.0` (the library stores canonical
    /// numbers).
    #[must_use]
    pub fn without_negative_zero(&self) -> Self {
        fn z(v: f64) -> f64 {
            if v == 0.0 { 0.0 } else { v }
        }
        fn zo(v: Option<f64>) -> Option<f64> {
            v.map(z)
        }
        let pwl = |p: &Vec<(f64, f64)>| p.iter().map(|&(a, b)| (z(a), z(b))).collect();
        let ratio = |r: &Option<AntennaRatio>| {
            r.as_ref().map(|r| match r {
                AntennaRatio::Value(v) => AntennaRatio::Value(z(*v)),
                AntennaRatio::Pwl(p) => AntennaRatio::Pwl(pwl(p)),
            })
        };
        let factor = |f: &Option<AntennaFactor>| {
            f.as_ref().map(|f| AntennaFactor {
                value: z(f.value),
                diffuse_only: f.diffuse_only,
            })
        };
        Self {
            oxide: self.oxide,
            area_ratio: zo(self.area_ratio),
            diff_area_ratio: ratio(&self.diff_area_ratio),
            cum_area_ratio: zo(self.cum_area_ratio),
            cum_diff_area_ratio: ratio(&self.cum_diff_area_ratio),
            area_factor: factor(&self.area_factor),
            side_area_ratio: zo(self.side_area_ratio),
            diff_side_area_ratio: ratio(&self.diff_side_area_ratio),
            cum_side_area_ratio: zo(self.cum_side_area_ratio),
            cum_diff_side_area_ratio: ratio(&self.cum_diff_side_area_ratio),
            side_area_factor: factor(&self.side_area_factor),
            cum_routing_plus_cut: self.cum_routing_plus_cut,
            gate_plus_diff: zo(self.gate_plus_diff),
            area_minus_diff: zo(self.area_minus_diff),
            area_diff_reduce_pwl: self.area_diff_reduce_pwl.as_ref().map(pwl),
        }
    }

    /// The piecewise linear tables, with a name for messages.
    #[must_use]
    pub fn tables(&self) -> Vec<(&'static str, &[(f64, f64)])> {
        let mut out = Vec::new();
        let ratios = [
            ("ANTENNADIFFAREARATIO", &self.diff_area_ratio),
            ("ANTENNACUMDIFFAREARATIO", &self.cum_diff_area_ratio),
            ("ANTENNADIFFSIDEAREARATIO", &self.diff_side_area_ratio),
            (
                "ANTENNACUMDIFFSIDEAREARATIO",
                &self.cum_diff_side_area_ratio,
            ),
        ];
        for (name, r) in ratios {
            if let Some(AntennaRatio::Pwl(p)) = r {
                out.push((name, p.as_slice()));
            }
        }
        if let Some(p) = &self.area_diff_reduce_pwl {
            out.push(("ANTENNAAREADIFFREDUCEPWL", p.as_slice()));
        }
        out
    }
}

/// The antenna data of a macro pin (LEF/DEF 6.0 p64 to p67, Macro Pin Statement). Areas are
/// square microns. The partial metal, partial cut and diffusion areas do not depend on the
/// oxide model; the gate area and the cumulative ratios do, so they are kept per model.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq)]
pub struct PinAntenna<N = LayerId> {
    /// `ANTENNADIFFAREA`.
    pub diff_area: Vec<LayerArea<N>>,
    /// `ANTENNAPARTIALMETALAREA`.
    pub partial_metal_area: Vec<LayerArea<N>>,
    /// `ANTENNAPARTIALMETALSIDEAREA`.
    pub partial_metal_side_area: Vec<LayerArea<N>>,
    /// `ANTENNAPARTIALCUTAREA`.
    pub partial_cut_area: Vec<LayerArea<N>>,
    /// The statements that follow an `ANTENNAMODEL`, one entry per oxide model in order of
    /// first use.
    pub models: Vec<PinAntennaModel<N>>,
}

/// An area on one layer, or on all layers (`layer` is `None`).
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq)]
pub struct LayerArea<N = LayerId> {
    /// `LAYER layerName`; `None` when the statement has none.
    pub layer: Option<N>,
    /// The area in square microns.
    pub area_um2: f64,
}

/// A cumulative area ratio on one layer.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq)]
pub struct LayerRatio<N = LayerId> {
    /// `LAYER layerName`.
    pub layer: N,
    /// The ratio.
    pub ratio: f64,
}

/// The pin antenna statements of one oxide model.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq)]
pub struct PinAntennaModel<N = LayerId> {
    /// The oxide model (`ANTENNAMODEL OXIDEn`).
    pub oxide: u8,
    /// `ANTENNAGATEAREA`.
    pub gate_area: Vec<LayerArea<N>>,
    /// `ANTENNAMAXAREACAR`.
    pub max_area_car: Vec<LayerRatio<N>>,
    /// `ANTENNAMAXSIDEAREACAR`.
    pub max_side_area_car: Vec<LayerRatio<N>>,
    /// `ANTENNAMAXCUTCAR`.
    pub max_cut_car: Vec<LayerRatio<N>>,
}

impl<N> Default for PinAntenna<N> {
    fn default() -> Self {
        Self {
            diff_area: Vec::new(),
            partial_metal_area: Vec::new(),
            partial_metal_side_area: Vec::new(),
            partial_cut_area: Vec::new(),
            models: Vec::new(),
        }
    }
}

impl<N> PinAntennaModel<N> {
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

impl<N: PartialEq> PinAntenna<N> {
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
    pub fn model_mut(&mut self, oxide: u8) -> &mut PinAntennaModel<N> {
        let i = if let Some(i) = self.models.iter().position(|m| m.oxide == oxide) {
            i
        } else {
            self.models.push(PinAntennaModel::new(oxide));
            self.models.len() - 1
        };
        &mut self.models[i]
    }

    /// Sets one area statement: the later value for a layer wins.
    pub fn set_area(list: &mut Vec<LayerArea<N>>, item: LayerArea<N>) {
        put(list, item, |a, b| a.layer == b.layer);
    }

    /// Sets one ratio statement: the later value for a layer wins.
    pub fn set_ratio(list: &mut Vec<LayerRatio<N>>, item: LayerRatio<N>) {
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

impl<N> PinAntenna<N> {
    /// The same data with the layers renamed by `f`.
    pub fn map_layers<M>(&self, f: &mut impl FnMut(&N) -> M) -> PinAntenna<M> {
        fn areas<N, M>(l: &[LayerArea<N>], f: &mut impl FnMut(&N) -> M) -> Vec<LayerArea<M>> {
            l.iter()
                .map(|a| LayerArea {
                    layer: a.layer.as_ref().map(&mut *f),
                    area_um2: a.area_um2,
                })
                .collect()
        }
        fn ratios<N, M>(l: &[LayerRatio<N>], f: &mut impl FnMut(&N) -> M) -> Vec<LayerRatio<M>> {
            l.iter()
                .map(|r| LayerRatio {
                    layer: f(&r.layer),
                    ratio: r.ratio,
                })
                .collect()
        }
        PinAntenna {
            diff_area: areas(&self.diff_area, f),
            partial_metal_area: areas(&self.partial_metal_area, f),
            partial_metal_side_area: areas(&self.partial_metal_side_area, f),
            partial_cut_area: areas(&self.partial_cut_area, f),
            models: self
                .models
                .iter()
                .map(|m| PinAntennaModel {
                    oxide: m.oxide,
                    gate_area: areas(&m.gate_area, f),
                    max_area_car: ratios(&m.max_area_car, f),
                    max_side_area_car: ratios(&m.max_side_area_car, f),
                    max_cut_car: ratios(&m.max_cut_car, f),
                })
                .collect(),
        }
    }

    /// Every layer the data names.
    pub fn layers(&self) -> impl Iterator<Item = &N> {
        let areas = self
            .diff_area
            .iter()
            .chain(&self.partial_metal_area)
            .chain(&self.partial_metal_side_area)
            .chain(&self.partial_cut_area)
            .filter_map(|a| a.layer.as_ref());
        let models = self.models.iter().flat_map(|m| {
            m.gate_area.iter().filter_map(|a| a.layer.as_ref()).chain(
                m.max_area_car
                    .iter()
                    .chain(&m.max_side_area_car)
                    .chain(&m.max_cut_car)
                    .map(|r| &r.layer),
            )
        });
        areas.chain(models)
    }

    /// Every `f64` the data holds, with a name for messages.
    #[must_use]
    pub fn reals(&self) -> Vec<(&'static str, f64)> {
        let mut out = Vec::new();
        let mut areas = |name: &'static str, l: &[LayerArea<N>]| {
            out.extend(l.iter().map(|a| (name, a.area_um2)));
        };
        areas("ANTENNADIFFAREA", &self.diff_area);
        areas("ANTENNAPARTIALMETALAREA", &self.partial_metal_area);
        areas("ANTENNAPARTIALMETALSIDEAREA", &self.partial_metal_side_area);
        areas("ANTENNAPARTIALCUTAREA", &self.partial_cut_area);
        for m in &self.models {
            areas("ANTENNAGATEAREA", &m.gate_area);
        }
        for m in &self.models {
            for (name, l) in [
                ("ANTENNAMAXAREACAR", &m.max_area_car),
                ("ANTENNAMAXSIDEAREACAR", &m.max_side_area_car),
                ("ANTENNAMAXCUTCAR", &m.max_cut_car),
            ] {
                out.extend(l.iter().map(|r| (name, r.ratio)));
            }
        }
        out
    }

    /// The same data with every `-0.0` written as `0.0`.
    #[must_use]
    pub fn without_negative_zero(mut self) -> Self {
        fn z(v: f64) -> f64 {
            if v == 0.0 { 0.0 } else { v }
        }
        fn fix<N>(l: &mut [LayerArea<N>]) {
            for a in l.iter_mut() {
                a.area_um2 = z(a.area_um2);
            }
        }
        fix(&mut self.diff_area);
        fix(&mut self.partial_metal_area);
        fix(&mut self.partial_metal_side_area);
        fix(&mut self.partial_cut_area);
        for m in &mut self.models {
            fix(&mut m.gate_area);
            for l in [
                &mut m.max_area_car,
                &mut m.max_side_area_car,
                &mut m.max_cut_car,
            ] {
                for r in l.iter_mut() {
                    r.ratio = z(r.ratio);
                }
            }
        }
        self
    }
}

/// A non-default routing rule (LEF/DEF 6.0 p76, Nondefault Rule).
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq)]
pub struct NonDefaultRule<L = Dbu, N = LayerId> {
    /// The rule name.
    pub name: String,
    /// `HARDSPACING`: spacing beyond the layer rules is a hard rule.
    pub hard_spacing: bool,
    /// The `LAYER` blocks, in file order.
    pub layers: Vec<NdrLayer<L, N>>,
    /// `USEVIA` names, in file order.
    pub use_vias: Vec<String>,
    /// `USEVIARULE` names, in file order.
    pub use_via_rules: Vec<String>,
    /// `MINCUTS cutLayerName numCuts`, in file order.
    pub min_cuts: Vec<(N, u32)>,
}

/// One `LAYER` block of a non-default rule.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq)]
pub struct NdrLayer<L = Dbu, N = LayerId> {
    /// The routing layer.
    pub layer: N,
    /// `WIDTH`.
    pub width: L,
    /// `SPACING`.
    pub spacing: Option<L>,
    /// `WIREEXTENSION`.
    pub wire_extension: Option<L>,
}

fn opt<A: Copy, B>(v: Option<A>, f: &mut impl FnMut(A) -> B) -> Option<B> {
    v.map(&mut *f)
}

impl<A: Copy, M> NonDefaultRule<A, M> {
    /// The same rule with every length passed through `f` and every layer through `g`.
    pub fn map<B, P>(
        &self,
        f: &mut impl FnMut(A) -> B,
        g: &mut impl FnMut(&M) -> P,
    ) -> NonDefaultRule<B, P> {
        NonDefaultRule {
            name: self.name.clone(),
            hard_spacing: self.hard_spacing,
            layers: self
                .layers
                .iter()
                .map(|l| NdrLayer {
                    layer: g(&l.layer),
                    width: f(l.width),
                    spacing: opt(l.spacing, f),
                    wire_extension: opt(l.wire_extension, f),
                })
                .collect(),
            use_vias: self.use_vias.clone(),
            use_via_rules: self.use_via_rules.clone(),
            min_cuts: self.min_cuts.iter().map(|(l, n)| (g(l), *n)).collect(),
        }
    }
}

impl<A: Copy> EolSpacing<A> {
    pub(crate) fn map<B>(&self, f: &mut impl FnMut(A) -> B) -> EolSpacing<B> {
        EolSpacing {
            space: f(self.space),
            eol_width: f(self.eol_width),
            exact_width: self.exact_width,
            wrong_dir_space: opt(self.wrong_dir_space, f),
            opposite_width: opt(self.opposite_width, f),
            within: f(self.within),
            wrong_dir_within: opt(self.wrong_dir_within, f),
            same_mask: self.same_mask,
            end_prl: self.end_prl.map(|(a, b)| (f(a), f(b))),
            end_to_end: self.end_to_end.as_ref().map(|e| EolEndToEnd {
                space: f(e.space),
                cut_space: e.cut_space.map(|(a, b)| (f(a), f(b))),
                extension: e.extension.map(|(a, b)| (f(a), opt(b, f))),
                other_end_width: opt(e.other_end_width, f),
            }),
            length: self.length.as_ref().map(|l| match *l {
                EolLength::Max(v) => EolLength::Max(f(v)),
                EolLength::Min { length, two_sides } => EolLength::Min {
                    length: f(length),
                    two_sides,
                },
            }),
            parallel_edge: self.parallel_edge.as_ref().map(|p| EolParallelEdge {
                subtract_eol_width: p.subtract_eol_width,
                space: f(p.space),
                within: f(p.within),
                prl: opt(p.prl, f),
                min_length: opt(p.min_length, f),
                two_edges: p.two_edges,
                same_metal: p.same_metal,
                non_eol_corner_only: p.non_eol_corner_only,
                parallel_same_mask: p.parallel_same_mask,
            }),
            enclose_cut: self.enclose_cut.as_ref().map(|e| EolEncloseCut {
                side: e.side,
                within: f(e.within),
                cut_spacing: f(e.cut_spacing),
                all_cuts: e.all_cuts,
            }),
        }
    }
}

impl<A: Copy> EolKeepOut<A> {
    pub(crate) fn map<B>(&self, f: &mut impl FnMut(A) -> B) -> EolKeepOut<B> {
        EolKeepOut {
            eol_width: f(self.eol_width),
            backward: f(self.backward),
            side: f(self.side),
            forward: f(self.forward),
            except_within: self.except_within.map(|(a, b)| (f(a), f(b))),
            corner_only: self.corner_only,
        }
    }
}

impl<A: Copy> CornerSpacing<A> {
    pub(crate) fn map<B>(&self, f: &mut impl FnMut(A) -> B) -> CornerSpacing<B> {
        CornerSpacing {
            corner: match &self.corner {
                CornerKind::Convex {
                    same_mask,
                    only,
                    except_eol,
                } => CornerKind::Convex {
                    same_mask: *same_mask,
                    only: only.as_ref().map(|o| match *o {
                        ConvexOnly::CornerOnly(v) => ConvexOnly::CornerOnly(f(v)),
                        ConvexOnly::CornerToCorner => ConvexOnly::CornerToCorner,
                    }),
                    except_eol: except_eol.as_ref().map(|e| ExceptEol {
                        eol_width: f(e.eol_width),
                        jog_length: opt(e.jog_length, f),
                        edge_length: opt(e.edge_length, f),
                        include_l_shape: e.include_l_shape,
                    }),
                },
                CornerKind::Concave {
                    min_length,
                    except_notch,
                } => CornerKind::Concave {
                    min_length: opt(*min_length, f),
                    except_notch: except_notch.map(|n| opt(n, f)),
                },
            },
            except_same: self.except_same,
            rows: self
                .rows
                .iter()
                .map(|r| CornerSpacingRow {
                    width: f(r.width),
                    spacing: f(r.spacing),
                    spacing2: opt(r.spacing2, f),
                })
                .collect(),
        }
    }
}

impl<A: Copy> WidthTable<A> {
    pub(crate) fn map<B>(&self, f: &mut impl FnMut(A) -> B) -> WidthTable<B> {
        WidthTable {
            widths: self.widths.iter().map(|v| f(*v)).collect(),
            wrong_direction: self.wrong_direction,
            orthogonal: self.orthogonal,
        }
    }
}

impl<A: Copy> Pitch<A> {
    pub(crate) fn map<B>(&self, f: &mut impl FnMut(A) -> B) -> Pitch<B> {
        Pitch {
            pitch: f(self.pitch),
            pitch_y: opt(self.pitch_y, f),
            first_last: opt(self.first_last, f),
        }
    }
}

impl<A: Copy> MinimumCut<A> {
    pub(crate) fn map<B>(&self, f: &mut impl FnMut(A) -> B) -> MinimumCut<B> {
        MinimumCut {
            cuts: self.cuts,
            width: f(self.width),
            within: opt(self.within, f),
            from: self.from,
            length: self.length.map(|(a, b)| (f(a), f(b))),
        }
    }
}

impl<A: Copy> CutClass<A> {
    pub(crate) fn map<B>(&self, f: &mut impl FnMut(A) -> B) -> CutClass<B> {
        CutClass {
            name: self.name.clone(),
            width: f(self.width),
            length: opt(self.length, f),
            cuts: self.cuts,
        }
    }
}

impl<A: Copy, M> CutSpacingTable<A, M> {
    pub(crate) fn map<B, P>(
        &self,
        f: &mut impl FnMut(A) -> B,
        g: &mut impl FnMut(&M) -> P,
    ) -> CutSpacingTable<B, P> {
        CutSpacingTable {
            default: opt(self.default, f),
            same: self.same,
            layer: self.layer.as_ref().map(|l| CutTableLayer {
                layer: g(&l.layer),
                no_stack: l.no_stack,
                non_zero_enclosure: l.non_zero_enclosure,
            }),
            center_to_center: self.center_to_center.clone(),
            center_and_edge: self.center_and_edge.clone(),
            prl: self.prl.as_ref().map(|p| CutTablePrl {
                prl: f(p.prl),
                horizontal: p.horizontal,
                max_xy: p.max_xy,
                pairs: p.pairs.iter().map(|&(a, b, v)| (a, b, f(v))).collect(),
            }),
            cols: self.cols.clone(),
            rows: self.rows.clone(),
            entries: self
                .entries
                .iter()
                .map(|e| CutTableEntry {
                    spacing1: opt(e.spacing1, f),
                    spacing2: opt(e.spacing2, f),
                })
                .collect(),
        }
    }

    /// Every cut class reference of the table.
    pub fn class_refs(&self) -> impl Iterator<Item = CutClassRef> + '_ {
        let pairs = self
            .center_to_center
            .iter()
            .chain(self.center_and_edge.iter().flat_map(|(_, p)| p.iter()))
            .flat_map(|&(a, b)| [a, b]);
        let prl = self
            .prl
            .iter()
            .flat_map(|p| p.pairs.iter().flat_map(|&(a, b, _)| [a, b]));
        self.cols
            .iter()
            .chain(self.rows.iter())
            .copied()
            .chain(pairs)
            .chain(prl)
    }

    /// True when the entries have the shape of the rows and columns.
    #[must_use]
    pub fn well_formed(&self) -> bool {
        !self.cols.is_empty()
            && !self.rows.is_empty()
            && self.rows.len().checked_mul(self.cols.len()) == Some(self.entries.len())
    }
}

impl<A: Copy> CutEnclosure<A> {
    pub(crate) fn map<B>(&self, f: &mut impl FnMut(A) -> B) -> CutEnclosure<B> {
        CutEnclosure {
            cut_class: self.cut_class,
            side: self.side,
            kind: match self.kind {
                CutEnclosureKind::Plain {
                    overhang1,
                    overhang2,
                } => CutEnclosureKind::Plain {
                    overhang1: f(overhang1),
                    overhang2: f(overhang2),
                },
                CutEnclosureKind::EndSide { end, side } => CutEnclosureKind::EndSide {
                    end: f(end),
                    side: f(side),
                },
                CutEnclosureKind::Eol {
                    eol_width,
                    min_length,
                    eol_only,
                    short_edge_on_eol,
                    overhang1,
                    overhang2,
                } => CutEnclosureKind::Eol {
                    eol_width: f(eol_width),
                    min_length: opt(min_length, f),
                    eol_only,
                    short_edge_on_eol,
                    overhang1: f(overhang1),
                    overhang2: f(overhang2),
                },
            },
            width: self.width.as_ref().map(|w| CutEnclosureWidth {
                width: f(w.width),
                except_extra_cut: opt(w.except_extra_cut, f),
                prl: w.prl,
            }),
        }
    }
}

/// True when `v` is ascending (equal neighbours allowed).
pub(crate) fn ascending<L: PartialOrd>(v: impl IntoIterator<Item = L>) -> bool {
    let mut it = v.into_iter();
    let Some(mut prev) = it.next() else {
        return true;
    };
    for x in it {
        if x < prev {
            return false;
        }
        prev = x;
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r(class: u32) -> CutClassRef {
        CutClassRef { class, edge: None }
    }

    #[test]
    fn cut_table_entries_are_row_major() {
        let e = |a: i32| CutTableEntry {
            spacing1: Some(a),
            spacing2: None,
        };
        let t: CutSpacingTable = CutSpacingTable {
            default: Some(34),
            same: None,
            layer: None,
            center_to_center: Vec::new(),
            center_and_edge: None,
            prl: None,
            cols: vec![r(0), r(1), r(2)],
            rows: vec![r(0), r(1)],
            entries: (0..6).map(e).collect(),
        };
        assert!(t.well_formed());
        assert_eq!(t.entry(1, 0), Some(e(3)));
        assert_eq!(t.entry(0, 2), Some(e(2)));
        assert_eq!(t.entry(0, 3), None);
        assert_eq!(t.entry(2, 0), None);
        let mut bad = t.clone();
        bad.entries.pop();
        assert!(!bad.well_formed());
    }

    #[test]
    fn ascending_allows_equal_neighbours() {
        assert!(ascending([1, 2, 2, 3]));
        assert!(!ascending([1, 3, 2]));
        assert!(ascending(Vec::<i32>::new()));
    }

    #[test]
    fn antenna_reals_cover_tables() {
        let a = AntennaRules {
            oxide: 1,
            diff_area_ratio: Some(AntennaRatio::Pwl(vec![(0.0, 75.0), (0.0125, 75.0)])),
            area_factor: Some(AntennaFactor {
                value: 2.0,
                diffuse_only: true,
            }),
            ..AntennaRules::default()
        };
        assert_eq!(
            a.reals(),
            [
                ("ANTENNAAREAFACTOR", 2.0),
                ("ANTENNADIFFAREARATIO", 0.0),
                ("ANTENNADIFFAREARATIO", 75.0),
                ("ANTENNADIFFAREARATIO", 0.0125),
                ("ANTENNADIFFAREARATIO", 75.0),
            ]
        );
        assert_eq!(a.tables().len(), 1);
    }
}
