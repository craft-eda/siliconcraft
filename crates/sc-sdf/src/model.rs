//! The model of an SDF file: the subset of IEEE Std 1497-2001 (SDF 3.0) that [`crate::write()`]
//! writes. Page numbers are the printed pages of the standard.
//!
//! All delay and check values are in picoseconds. The writer writes them in the unit of the
//! header [`TimeScale`]. Names (instances, ports, cell types) and conditions are the text as it
//! stands in the file: the caller escapes them.

/// An SDF file: `DELAYFILE` with its header and its cells (5.1, p. 11; A.1.1, p. 67).
#[derive(Clone, Debug, PartialEq)]
pub struct Sdf {
    /// The header section.
    pub header: Header,
    /// The cells, in file order. The order matters only when two cells annotate the same
    /// property (5.3, p. 18), so the writer keeps it.
    pub cells: Vec<Cell>,
}

/// The header section (5.2, p. 13). Its `VOLTAGE` and `TEMPERATURE` are separate productions and
/// do not count for the rule that a file does not mix single values and triples. `SDFVERSION "3.0"` is always written first and `DATE` is
/// never written, so the same model gives the same bytes. The fields follow the order the
/// grammar fixes (Syntax 2, p. 13).
#[derive(Clone, Debug, PartialEq)]
pub struct Header {
    /// `DESIGN`, the design name (5.2.2, p. 13).
    pub design: Option<String>,
    /// `VENDOR` (5.2.4, p. 14).
    pub vendor: Option<String>,
    /// `PROGRAM`, the name of the program that wrote the file (5.2.5, p. 14).
    pub program: Option<String>,
    /// `VERSION`, the version of that program (5.2.6, p. 15).
    pub program_version: Option<String>,
    /// `DIVIDER`, the character between the levels of a hierarchical path (5.2.7, p. 15).
    pub divider: Divider,
    /// `VOLTAGE` in volts, a single number or a triple (5.2.8, p. 16). [`RValue::Empty`] is not
    /// a voltage.
    pub voltage: Option<RValue>,
    /// `PROCESS`, free text (5.2.9, p. 16).
    pub process: Option<String>,
    /// `TEMPERATURE` in degrees Celsius, a single number or a triple (5.2.10, p. 17).
    /// [`RValue::Empty`] is not a temperature.
    pub temperature: Option<RValue>,
    /// `TIMESCALE`, the unit of all time values in the file (5.2.11, p. 17).
    pub timescale: TimeScale,
}

/// The hierarchy divider `hchar` (5.2.7, p. 15): a slash or a period.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Divider {
    /// `/`.
    Slash,
    /// `.`, the default when a file has no `DIVIDER`.
    Period,
}

impl Divider {
    /// The character.
    #[must_use]
    pub const fn as_char(self) -> char {
        match self {
            Self::Slash => '/',
            Self::Period => '.',
        }
    }
}

/// `TIMESCALE timescale_number timescale_unit` (5.2.11, p. 17).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TimeScale {
    /// 1, 10 or 100.
    pub number: ScaleNumber,
    /// The unit.
    pub unit: ScaleUnit,
}

/// The `timescale_number` (Syntax 13, p. 17), written without a decimal point.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScaleNumber {
    /// 1.
    One,
    /// 10.
    Ten,
    /// 100.
    Hundred,
}

/// The `timescale_unit` (Syntax 13, p. 17).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScaleUnit {
    /// Seconds.
    S,
    /// Milliseconds.
    Ms,
    /// Microseconds.
    Us,
    /// Nanoseconds.
    Ns,
    /// Picoseconds.
    Ps,
    /// Femtoseconds.
    Fs,
}

impl TimeScale {
    /// `1 ns`, the unit a file without `TIMESCALE` has (5.2.11, p. 17).
    pub const NS: Self = Self {
        number: ScaleNumber::One,
        unit: ScaleUnit::Ns,
    };

    /// The text of the number: `1`, `10` or `100`.
    #[must_use]
    pub const fn number_text(self) -> &'static str {
        match self.number {
            ScaleNumber::One => "1",
            ScaleNumber::Ten => "10",
            ScaleNumber::Hundred => "100",
        }
    }

    /// The text of the unit: `s`, `ms`, `us`, `ns`, `ps` or `fs`.
    #[must_use]
    pub const fn unit_text(self) -> &'static str {
        match self.unit {
            ScaleUnit::S => "s",
            ScaleUnit::Ms => "ms",
            ScaleUnit::Us => "us",
            ScaleUnit::Ns => "ns",
            ScaleUnit::Ps => "ps",
            ScaleUnit::Fs => "fs",
        }
    }

    /// `e` such that one unit of this scale is `10^e` picoseconds.
    #[must_use]
    pub const fn exp10_ps(self) -> i32 {
        let unit = match self.unit {
            ScaleUnit::S => 12,
            ScaleUnit::Ms => 9,
            ScaleUnit::Us => 6,
            ScaleUnit::Ns => 3,
            ScaleUnit::Ps => 0,
            ScaleUnit::Fs => -3,
        };
        unit + match self.number {
            ScaleNumber::One => 0,
            ScaleNumber::Ten => 1,
            ScaleNumber::Hundred => 2,
        }
    }
}

/// A cell: the timing data of one region of the design (5.3, p. 18; Syntax 14).
#[derive(Clone, Debug, PartialEq)]
pub struct Cell {
    /// `CELLTYPE`, the name of the library cell, or the design for the top cell (5.3.1, p. 18).
    pub celltype: String,
    /// `INSTANCE`, the region the data applies to (5.3.2, p. 19).
    pub instance: Instance,
    /// The timing specifications, in order. Runs of delays are written in one `DELAY` with one
    /// `ABSOLUTE`, runs of checks in one `TIMINGCHECK` (5.3.3, p. 20; 5.4, p. 21; 5.5, p. 39).
    pub entries: Vec<Entry>,
}

/// The `cell_instance` of a cell (Syntax 16, p. 19).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Instance {
    /// `(INSTANCE)`: the level where the annotator applies the file, the place for the
    /// interconnect delays (5.3.2, p. 19).
    Top,
    /// `(INSTANCE *)`: every occurrence of the cell type (5.3.2, p. 19).
    All,
    /// `(INSTANCE a/b/c)`: a hierarchical path, with the divider of the header.
    Path(String),
}

/// One timing specification inside a cell.
#[derive(Clone, Debug, PartialEq)]
pub enum Entry {
    /// An absolute input-output path delay, with its condition if it has one (`iopath_def` 5.4.6,
    /// p. 28 and `cond_def` 5.4.7, p. 30). A simulator applies it to the specify path of the cell
    /// model with the same ports, edge and condition (IEEE Std 1800-2023 Clause 32, p. 924 on); a
    /// path without a condition annotates every path between the two ports (5.4.6, p. 29).
    IoPath {
        /// `COND` expression of `conditional_port_expr` (A.1.5, p. 73), as written in the file.
        cond: Option<String>,
        /// The input port, with an edge for an edge-sensitive path.
        input: PortSpec,
        /// The output port: no edge (5.4.6, p. 28).
        output: String,
        /// The `delval_list`: 1, 2, 3, 6 or 12 values (5.4.1, p. 22).
        values: Vec<RValue>,
    },
    /// An absolute interconnect delay from a driver port to a load port (`interconnect_def`
    /// 5.4.11, p. 33). Written in the cell of the scope that holds both ports.
    Interconnect {
        /// The driver: an output or bidirectional port.
        from: String,
        /// The load: an input or bidirectional port.
        to: String,
        /// The `delval_list`: 1, 2, 3, 6 or 12 values (5.4.1, p. 22).
        values: Vec<RValue>,
    },
    /// A timing check (5.5, p. 39).
    Check(TimingCheck),
}

/// A `port_spec`: a port, with an edge when the check or path is edge-sensitive (5.5.2, p. 43).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PortSpec {
    /// The edge, if any. Without one the entry matches every edge of the model (5.5.2, p. 43).
    pub edge: Option<Edge>,
    /// The `port_instance`: a path, with the divider of the header, ending in a port.
    pub port: String,
}

/// A `port_tchk`: a port spec, optionally under a condition (Syntax 37, p. 41). The condition
/// belongs to the port: a simulator uses the check only when it holds at the event of that
/// port (5.5.1, p. 42).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PortTchk {
    /// The port and its edge.
    pub spec: PortSpec,
    /// `COND` expression of `timing_check_condition` (A.1.6, p. 73): `node`, `~node`, `!node`
    /// or `node == constant`, as written in the file.
    pub cond: Option<String>,
}

/// An `edge_identifier` (5.5.2, p. 43; A.1, p. 71).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Edge {
    /// `posedge`.
    Posedge,
    /// `negedge`.
    Negedge,
    /// `01`.
    Rise01,
    /// `10`.
    Fall10,
    /// `0z`.
    Zero2Z,
    /// `z1`.
    Z2One,
    /// `1z`.
    One2Z,
    /// `z0`.
    Z2Zero,
}

impl Edge {
    /// The keyword.
    #[must_use]
    pub const fn keyword(self) -> &'static str {
        match self {
            Self::Posedge => "posedge",
            Self::Negedge => "negedge",
            Self::Rise01 => "01",
            Self::Fall10 => "10",
            Self::Zero2Z => "0z",
            Self::Z2One => "z1",
            Self::One2Z => "1z",
            Self::Z2Zero => "z0",
        }
    }

    /// The edge of a keyword.
    #[must_use]
    pub fn from_keyword(s: &str) -> Option<Self> {
        [
            Self::Posedge,
            Self::Negedge,
            Self::Rise01,
            Self::Fall10,
            Self::Zero2Z,
            Self::Z2One,
            Self::One2Z,
            Self::Z2Zero,
        ]
        .into_iter()
        .find(|e| e.keyword() == s)
    }
}

/// A timing check of a cell (5.5, p. 39; Syntax 36, p. 41).
#[derive(Clone, Debug, PartialEq)]
pub struct TimingCheck {
    /// Which check.
    pub kind: CheckKind,
    /// The first port: the data port of a setup or hold style check, the asynchronous control signal of
    /// a recovery or removal check (5.5.4 p. 44, 5.5.7 p. 46). `None` for `WIDTH` and `PERIOD`,
    /// which have one port (5.5.12 p. 51, 5.5.13 p. 51), and only for them.
    pub data: Option<PortTchk>,
    /// The second port: the clock or gate with the active edge (5.5.4, p. 44); the only port of
    /// `WIDTH` and `PERIOD`.
    pub reference: PortTchk,
    /// `SCOND`, the stamp condition of the second form of `SETUPHOLD` and `RECREM` (5.5.1,
    /// p. 42). It takes precedence over a `COND` and excludes one in the ports.
    pub scond: Option<String>,
    /// `CCOND`, the check condition of the second form of `SETUPHOLD` and `RECREM` (5.5.1,
    /// p. 42). Same rules as `scond`.
    pub ccond: Option<String>,
    /// The limits: two for `SETUPHOLD` (setup, hold) and `RECREM` (recovery, removal), one for
    /// the others (5.5.3, p. 43; 5.5.9, p. 48).
    pub values: Vec<RValue>,
}

/// The kind of a timing check.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CheckKind {
    /// `SETUP` (5.5.4, p. 44): data stable before the clock edge. Not negative.
    Setup,
    /// `HOLD` (5.5.5, p. 44): data stable after the clock edge. Not negative.
    Hold,
    /// `SETUPHOLD` (5.5.6, p. 45): both limits, either may be negative.
    SetupHold,
    /// `RECOVERY` (5.5.7, p. 46): release of an asynchronous control before the clock edge. Not
    /// negative.
    Recovery,
    /// `REMOVAL` (5.5.8, p. 47): release of an asynchronous control after the clock edge. Not
    /// negative.
    Removal,
    /// `RECREM` (5.5.9, p. 48): recovery and removal in one, either may be negative.
    RecRem,
    /// `WIDTH` (5.5.12, p. 51): minimum pulse width, one port. Not negative.
    Width,
    /// `PERIOD` (5.5.13, p. 51): minimum period, one port. Not negative.
    Period,
}

impl CheckKind {
    /// The keyword.
    #[must_use]
    pub const fn keyword(self) -> &'static str {
        match self {
            Self::Setup => "SETUP",
            Self::Hold => "HOLD",
            Self::SetupHold => "SETUPHOLD",
            Self::Recovery => "RECOVERY",
            Self::Removal => "REMOVAL",
            Self::RecRem => "RECREM",
            Self::Width => "WIDTH",
            Self::Period => "PERIOD",
        }
    }

    /// The check of a keyword.
    #[must_use]
    pub fn from_keyword(s: &str) -> Option<Self> {
        [
            Self::Setup,
            Self::Hold,
            Self::SetupHold,
            Self::Recovery,
            Self::Removal,
            Self::RecRem,
            Self::Width,
            Self::Period,
        ]
        .into_iter()
        .find(|k| k.keyword() == s)
    }

    /// The number of limits the check has: two for `SETUPHOLD` and `RECREM`, else one.
    #[must_use]
    pub const fn limits(self) -> usize {
        match self {
            Self::SetupHold | Self::RecRem => 2,
            _ => 1,
        }
    }

    /// Whether a negative limit is legal (5.5.3, p. 43): only in `SETUPHOLD` and `RECREM`.
    #[must_use]
    pub const fn signed(self) -> bool {
        matches!(self, Self::SetupHold | Self::RecRem)
    }

    /// Whether the check has one port (`WIDTH`, `PERIOD`) and not two.
    #[must_use]
    pub const fn single_port(self) -> bool {
        matches!(self, Self::Width | Self::Period)
    }
}

/// An `rvalue` (Syntax 22, p. 24) or, for a check, a `value` (A.1.4, p. 72). A file holds
/// [`Single`](Self::Single) values or [`Triple`](Self::Triple)s, never both: a single number
/// and an `rtriple` are not mixed in one file (5.4.1, p. 24).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum RValue {
    /// `()`: no value computed. The annotator changes nothing (5.4.1, p. 23).
    Empty,
    /// `(v)`: one number for the whole file.
    Single(f64),
    /// `(min:typ:max)`: the values of three corners. A missing number leaves its colons in
    /// place; at least one number is present (5.4.1, p. 24).
    Triple {
        /// The first number: the minimum.
        min: Option<f64>,
        /// The second number: typical.
        typ: Option<f64>,
        /// The third number: the maximum.
        max: Option<f64>,
    },
}
