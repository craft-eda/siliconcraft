#![doc = include_str!("format.md")]

pub mod format;
pub mod intern;
pub mod model;
pub mod route;

pub use format::{
    FORMAT_VERSION, HEADER_FIELDS, LibraryError, MAGIC, Meta, decode, encode, input_hash,
    write_file,
};
pub use intern::ArcInterner;
pub use model::{
    Aig, ArcKind, ClockGate, DelayKind, DesignRules, Direction, Family, Fit, FittedDelay, FnVar,
    Footprint, Function, GateEdge, GateTest, InputDigest, InputRole, Layer, LayerKind, Library,
    Line, MAX_TREE_STAGES, Master, MasterBus, MasterClass, MasterPin, Nldm, PinDirection,
    PinThresholds, PinUse, RefSlew, RefSlewSource, Repeater, RepeaterPins, Sense, SeqKind,
    Sequential, Shape, Site, SiteClass, SlewFit, SourceUnits, SpecialRole, Symmetry, Table,
    TableVar, Thresholds, TimingArc, ideal_tree_stages,
};
pub use route::{
    CutSpacing, Enclosure, EnclosureSide, LayerRules, MAX_VIA_CUTS, MinEnclosedArea, MinStep,
    MinStepKind, ParallelEdge, RangeThen, RouteRules, Spacing, SpacingRule, SpacingTable,
    TwoWidthsRow, ViaDef, ViaParams, ViaRule, ViaRuleLayer, unhonoured_rule_warnings,
};
