#![doc = include_str!("format.md")]

pub mod format;
pub mod intern;
pub mod io;
pub mod model;
mod rc_model;
pub mod route;
pub mod rules;
pub mod table;

pub use format::{
    FORMAT_VERSION, HEADER_FIELDS, LibraryError, MAGIC, Meta, decode, encode, input_hash,
    write_file,
};
pub use intern::ArcInterner;
pub use io::{
    ClassSub, Domain, InputLevels, IoCell, IoRole, MasterIo, OutputLevels, PadSupply, PinPad,
    Polarity, Role,
};
pub use model::{
    Aig, ArcKind, ClearPresetValue, ClockGate, ClockPass, DelayKind, DesignRules, Direction,
    DriverWaves, Family, Fit, FittedDelay, FnVar, Footprint, Foreign, Function, GateEdge, GateTest,
    InputDigest, InputRole, InternalPowerArc, Layer, LayerKind, LayerMaskShift, LeakageState,
    Library, LibraryExtra, Line, MAX_TABLE_VARS, MAX_TREE_STAGES, Master, MasterBus, MasterClass,
    MasterFrame, MasterLowPower, MasterPin, MinPeriod, MinPulseWidth, Nldm, OperatingCondition,
    PgType, PinDirection, PinLowPower, PinPulse, PinRole, PinSupply, PinThresholds, PinUse,
    RefSlew, RefSlewSource, RelatedPins, Repeater, RepeaterPins, RetentionCondition, ScanRoles,
    ScanSource, SdfCond, SdfEdges, Sense, SeqKind, Sequential, Shape, ShiftClass, Site, SiteClass,
    SlewFit, SourceUnits, SpecialRole, Symmetry, Table, TableVar, Thresholds, TimingArc,
    WaveAbsent, WaveSource, WireLoad, WireLoadRange, WireLoadSelection, WireLoads, cofactor_bits,
    ideal_tree_stages,
};
pub use rc_model::{RcChoices, RcModel, RcStack};
pub use route::{
    CutSpacing, Enclosure, EnclosureSide, LayerRules, MAX_VIA_CUTS, MinEnclosedArea, MinStep,
    MinStepKind, ParallelEdge, RangeThen, RouteRules, Spacing, SpacingRule, SpacingTable,
    TwoWidthsRow, ViaDef, ViaParams, ViaRule, ViaRuleLayer, area_dbu2, enclosure_choices,
    unhonoured_rule_warnings,
};
pub use rules::{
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
pub use table::lookup_grid;
