//! LEF reader: scanner, parse model, routing, `LEF58_*` and antenna rules, construct table,
//! inventory and reader codes (`LEF0001` to `LEF0017`).
//!
//! No database: `sc-libbuild` maps this parse model into the compiled library.

pub mod codes;
pub mod constructs;
#[cfg(any(test, feature = "testing"))]
#[doc(hidden)]
pub mod fuzz;
pub mod model;
pub mod read;
pub mod route_model;
pub mod rules_model;
pub mod scan;

// Crate-private aliases keep the `crate::` paths of the reader modules valid.
#[cfg(test)]
pub(crate) use craft_format::span;
pub(crate) use craft_format::{ReadResult, Span, Spanned, check_len, coverage, folds, lefdef};
pub(crate) use craft_text::num;

pub use codes::{
    CODES, LEF0001, LEF0002, LEF0003, LEF0004, LEF0005, LEF0006, LEF0007, LEF0008, LEF0009,
    LEF0010, LEF0011, LEF0012, LEF0013, LEF0014, LEF0015, LEF0016, LEF0017,
};
pub use constructs::{CONSTRUCTS, INTRODUCED};
pub use model::{
    ABSTRACT_PROPERTY, DEFAULT_BUSBITCHARS, DEFAULT_DIVIDERCHAR, Layer, LayerMaskShift, Lef, Macro,
    NonDefault, Pin, PolygonShape, Shape, Site, Stmts, Via, ViaGen, ViaLayer, ViaPolygon, ViaRect,
    ViaRule, ViaRuleLayer,
};
pub use read::read;
pub use route_model::{
    CutSpacing, Enclosure, EnclosureSide, LayerRules, MinEnclosedArea, MinStep, MinStepKind,
    ParallelEdge, RangeThen, Spacing, SpacingRule, SpacingTable, TwoWidthsRow,
};
pub use rules_model::{
    AdjacentCuts, AdjacentEnclosure, AdjacentPrl, AntennaFactor, AntennaRatio, AntennaRules,
    AreaEdgeLength, AreaRule, ConvexOnly, CornerKind, CornerSpacing, CornerSpacingRow, CutClass,
    CutClassRef, CutEdge, CutEnclosure, CutEnclosureKind, CutEnclosureWidth, CutExceptEnclosure,
    CutSameKind, CutSpacingTable, CutTableEntry, CutTableLayer, CutTablePrl, EolEncloseCut,
    EolEnclosure, EolEnclosureNeed, EolEndToEnd, EolKeepOut, EolLength, EolParallelEdge,
    EolSpacing, ExactSpanLength, ExceptEol, ExceptSame, KeepOutClauses, KeepOutCut, KeepOutEdge,
    KeepOutLineEnd, KeepOutMask, KeepOutOtherEol, KeepOutWay, LayerArea, LayerRatio, LineEndGap,
    MinSize, MinimumCut, NdrLayer, NonDefaultRule, PinAntenna, PinAntennaModel, Pitch, RectOnly,
    RightWayOnGridOnly, RoutingSpacingTable, RoutingTableKind, SpanAllowance, SpanLengthRow,
    SpanLengthTable, SpanRowEol, WidthTable,
};

/// The inventory of the LEF references: one line per construct (see the file header).
pub const INVENTORY: &str = include_str!("../data/lef-inventory.tsv");

/// The versions that inventory entries may cite in their version column: the Language Reference
/// that has the construct. A file may declare `VERSION` 5.7, 5.8 or 6.0 (`Version`); 5.7 is
/// read with the 5.8 rules without the 5.8 additions, so no entry cites it.
pub const VERSIONS: &[&str] = &["5.8", "6.0"];
