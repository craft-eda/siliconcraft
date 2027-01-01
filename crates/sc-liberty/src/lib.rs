//! The Liberty reader: a statement scanner, a model, a typed reader and function expressions.

pub mod codes;
pub mod constructs;
pub mod expr;
#[cfg(any(test, feature = "testing"))]
#[doc(hidden)]
pub mod fuzz;
pub mod include;
pub mod model;
pub mod read;
pub mod scan;

pub use codes::{
    CODES, LIB0001, LIB0002, LIB0003, LIB0004, LIB0005, LIB0006, LIB0007, LIB0008, LIB0009,
    LIB0010, LIB0011, LIB0012, LIB0013, LIB0014, LIB0015, LIB0016, LIB0017, LIB0018, LIB0019,
    LIB0020, LIB0022, LIB0023, LIB0024, LIB0025, LIB0026,
};
pub use constructs::CONSTRUCTS;
pub use include::{FolderIncludes, Includes, OpenedFile};
pub use model::locate;
pub use model::{
    BaseCurves, Bus, BusKind, BusType, COMB_INPUTS, CcsnStage, Cell, CellAreaDef, CompactCcs,
    CompactCcsPower, CompactLutTemplate, CurrentVector, CurveY, DcCurrent, DcCurrentTemplate,
    DynamicCurrent, GateLeakage, Include, IndexList, InputVoltage, InternalPower,
    IntrinsicCapacitance, IntrinsicParasitic, IntrinsicResistance, LeakageCurrent, LeakageGroup,
    LeakagePgCurrent, Library, LutValues, MinPeriod, MinPulseWidth, OcvArc, OcvDerate,
    OcvDerateFactors, OcvDerateType, OcvPath, OcvRf, OcvStat, OcvTable, OcvTableTemplate,
    OcvVariable, OperatingConditions, OutputCurrent, OutputCurrentTemplate, OutputVoltage,
    PadSlots, PgCurrent, PgCurrentTemplate, PgPin, Pin, PinThresholds, PowerRail, PowerSupply,
    ReceiverCapacitance, ReceiverTable, ReceiverTables, RetentionCondition, SdfEdges, Seq, SeqKind,
    SigmaType, SignalType, SwitchingGroup, Table, TableKind, Template, TestCell, TestPin,
    Thresholds, Timing, TotalCapacitance, VectorGroup, VoltageMap, VoltageStateRange,
    VoltageStateRangeList, WireLoad, WireLoadRange, WireLoadSelection,
};
pub use read::{read, read_with};

/// The inventory of the Liberty references: one line per construct (see the file header).
pub const INVENTORY: &str = include_str!("../data/liberty-inventory.tsv");

/// The versions of the published references that inventory entries cite: the suite R-2020.09
/// (Reference Manual and User Guide Volumes 1 and 2) and the three CCS characterization guides.
pub const VERSIONS: &[&str] = &["2020.09", "UG2-2007.03", "CCST-3.4", "CCSN-1.4", "CCSP-5.0"];
