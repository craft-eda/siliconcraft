//! The `.sclib` file format: header, metadata and body.
//!
//! See the module documentation of [`crate::library`] for the layout.

use std::fmt::Arguments;
use std::fs;
use std::path::Path;

use craft_api::diag::{Code, CodeInfo, Diagnostic};
use craft_core::id::{FamilyId, LayerId};
use serde::{Deserialize, Serialize};

use super::intern::ArcInterner;
use super::model::{
    Aig, ClockGate, DelayKind, DriverWaves, Fit, FnVar, Function, GateTest, InputRole, Layer,
    Library, Master, MasterPin, Nldm, PgType, PinDirection, PinThresholds, ScanRoles, SeqKind,
    Sequential, Shape, Table, Thresholds, WaveSource,
};
use super::rules::{KeepOutMask, RoutingTableKind};

/// The format version. The format is not stable and stays at 1.
pub const FORMAT_VERSION: u32 = 1;

/// The file magic.
pub const MAGIC: [u8; 8] = *b"SCLIB\0\0\0";

/// Domain tag of the input hash.
const INPUT_TAG: &[u8] = b"sclib-input\0";

/// Size of the fixed header in bytes.
const HEADER_LEN: usize = 8 + 4 + 32 + 32 + 8 + 4;

/// Header fields for the reference page: name, type, meaning.
pub const HEADER_FIELDS: &[(&str, &str, &str)] = &[
    ("magic", "[u8; 8]", "The bytes `SCLIB\\0\\0\\0`."),
    ("version", "u32", "The format version."),
    (
        "input_hash",
        "[u8; 32]",
        "The build cache key: blake3 over the format version, the input files with their roles, the lib-build knobs and the tool version.",
    ),
    (
        "body_blake3",
        "[u8; 32]",
        "blake3 of the body bytes. This is the identity of the library, used by designs and checkpoint hashes.",
    ),
    ("body_len", "u64", "Length of the body in bytes."),
    ("meta_len", "u32", "Length of the metadata block in bytes."),
];

/// The file does not start with the `.sclib` magic.
pub const SCL0001: Code = Code::error("SCL0001");
/// The file has an unsupported format version.
pub const SCL0002: Code = Code::error("SCL0002");
/// The file is shorter than its header says.
pub const SCL0003: Code = Code::error("SCL0003");
/// The body hash does not match the body.
pub const SCL0004: Code = Code::error("SCL0004");
/// The body or metadata could not be decoded.
pub const SCL0005: Code = Code::error("SCL0005");
/// The body is not the canonical encoding of the library it holds.
pub const SCL0006: Code = Code::error("SCL0006");
/// A number in the library is not finite.
pub const SCL0007: Code = Code::error("SCL0007");
/// The library breaks a structural rule.
pub const SCL0008: Code = Code::error("SCL0008");
/// A threshold or the slew derate of the library is out of range.
pub const SCL0009: Code = Code::error("SCL0009");
/// A lower slew threshold is not below the upper one of the same edge.
pub const SCL0010: Code = Code::error("SCL0010");
/// The body matches its hash but is not in the library layout this tool reads.
pub const SCL0011: Code = Code::error("SCL0011");

/// The codes of the `.sclib` reader and writer.
pub const CODES: &[CodeInfo] = &[
    CodeInfo {
        code: SCL0001,
        summary: "not a .sclib file",
        explanation: "The file does not start with the `.sclib` magic bytes. Check that the path \
                      names a compiled library. Severity: error.",
    },
    CodeInfo {
        code: SCL0002,
        summary: "unsupported .sclib format version",
        explanation: "The format version in the header is not the version this tool reads. The \
                      message names both versions. Rebuild the library with this tool. \
                      Severity: error.",
    },
    CodeInfo {
        code: SCL0003,
        summary: ".sclib file truncated",
        explanation: "The file is shorter than its header says. The copy or the download is \
                      probably incomplete. Severity: error.",
    },
    CodeInfo {
        code: SCL0004,
        summary: ".sclib body does not match its hash",
        explanation: "The blake3 of the body bytes differs from the hash in the header. The file \
                      is damaged. Rebuild or fetch the library again. Severity: error.",
    },
    CodeInfo {
        code: SCL0005,
        summary: ".sclib metadata cannot be decoded",
        explanation: "The metadata block is not valid postcard data for the metadata type, or \
                      the library cannot be encoded. The message gives the encoder or decoder \
                      error. Severity: error.",
    },
    CodeInfo {
        code: SCL0006,
        summary: ".sclib body not in canonical form",
        explanation: "Encoding the decoded library gives other bytes than the file holds, or \
                      the file has trailing bytes. Only the writer of this tool makes \
                      canonical files. Severity: error.",
    },
    CodeInfo {
        code: SCL0007,
        summary: "number in the library not finite",
        explanation: "A number in the library is NaN or infinite. The message names the field. \
                      Severity: error.",
    },
    CodeInfo {
        code: SCL0008,
        summary: "library breaks a structural rule",
        explanation: "The library breaks a rule such as a sort order, an index range, a table \
                      shape, a function shape, `-0.0` or a fit range. The message names the rule. \
                      This is a bug in the writer or a damaged file. Severity: error.",
    },
    CodeInfo {
        code: SCL0009,
        summary: "threshold out of range",
        explanation: "A threshold of the library or of a pin is not strictly between 0 and 100 \
                      percent, or the slew derate is not in (0, 1]. The message names the \
                      attribute. This is a bug in the writer or a damaged file. \
                      Severity: error.",
    },
    CodeInfo {
        code: SCL0010,
        summary: "lower slew threshold not below the upper one",
        explanation: "A lower slew threshold is equal to or above the upper slew threshold of \
                      the same edge, in the library or in a pin (with the library value for \
                      one the pin does not set). The message names both attributes and values. \
                      This is a bug in the writer or a damaged file. Severity: error.",
    },
    CodeInfo {
        code: SCL0011,
        summary: ".sclib library layout differs from this tool",
        explanation: "The body matches its hash, so the file is intact, but it does not decode \
                      as the library layout this tool reads: a tool with another layout wrote \
                      it. Rebuild the library with `siliconcraft lib build`. Severity: error.",
    },
];

/// File metadata. It sits outside the hash: it is not part of the build input.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Meta {
    /// Version of the tool that wrote the file.
    pub tool_version: String,
    /// Paths of the build inputs, as given on the command line.
    pub input_paths: Vec<String>,
}

/// Errors of the `.sclib` reader and writer.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum LibraryError {
    /// The file does not start with the `.sclib` magic.
    #[error("not a .sclib file (bad magic)")]
    BadMagic,
    /// The format version is not supported.
    #[error("unsupported .sclib format version {found} (expected {FORMAT_VERSION})")]
    Version {
        /// The version in the file.
        found: u32,
    },
    /// The file is shorter than its header says.
    #[error("the .sclib file is truncated")]
    Truncated,
    /// The body hash does not match the body.
    #[error("the .sclib body does not match its hash")]
    BodyHash,
    /// The metadata could not be decoded, or the library could not be encoded.
    #[error("cannot decode the .sclib file: {0}")]
    Decode(String),
    /// The body matches its hash but does not decode as this tool's library layout.
    #[error(
        "the library layout of this file differs from the one this sc reads; rebuild it with \
         `siliconcraft lib build`"
    )]
    Layout,
    /// The body is not the canonical encoding of the library it holds.
    #[error("the .sclib body is not in canonical form")]
    NotCanonical,
    /// A number in the library is not finite.
    #[error("{field} is not finite")]
    NonFinite {
        /// Where the number is.
        field: String,
    },
    /// The library breaks a structural rule.
    #[error("invalid library: {what}")]
    Invalid {
        /// The rule that failed.
        what: String,
    },
    /// A threshold or the slew derate is out of range.
    #[error("threshold out of range: {what}")]
    Threshold {
        /// The attribute and the rule that failed.
        what: String,
    },
    /// A lower slew threshold is not below the upper one.
    #[error("slew thresholds out of order: {what}")]
    ThresholdOrder {
        /// The two attributes and their values.
        what: String,
    },
}

impl From<LibraryError> for Diagnostic {
    fn from(e: LibraryError) -> Self {
        let code = match e {
            LibraryError::BadMagic => SCL0001,
            LibraryError::Version { .. } => SCL0002,
            LibraryError::Truncated => SCL0003,
            LibraryError::BodyHash => SCL0004,
            LibraryError::Decode(_) => SCL0005,
            LibraryError::NotCanonical => SCL0006,
            LibraryError::NonFinite { .. } => SCL0007,
            LibraryError::Invalid { .. } => SCL0008,
            LibraryError::Threshold { .. } => SCL0009,
            LibraryError::ThresholdOrder { .. } => SCL0010,
            LibraryError::Layout => SCL0011,
        };
        Diagnostic::new(code, e.to_string())
    }
}

fn invalid(what: impl Into<String>) -> LibraryError {
    LibraryError::Invalid { what: what.into() }
}

/// Checks that a number is finite and not `-0.0`.
fn num(v: f64, field: Arguments<'_>) -> Result<(), LibraryError> {
    if !v.is_finite() {
        return Err(LibraryError::NonFinite {
            field: field.to_string(),
        });
    }
    if v == 0.0 && v.is_sign_negative() {
        return Err(invalid(format!("{field} is -0.0")));
    }
    Ok(())
}

fn threshold_error(what: impl Into<String>) -> LibraryError {
    LibraryError::Threshold { what: what.into() }
}

/// Checks a percentage: finite and strictly between 0 and 100.
fn pct(v: f64, field: Arguments<'_>) -> Result<(), LibraryError> {
    num(v, format_args!("{field}"))?;
    if v > 0.0 && v < 100.0 {
        Ok(())
    } else {
        Err(threshold_error(format!(
            "{field} is {v}, not between 0 and 100"
        )))
    }
}

fn lower_below_upper(
    lower: f64,
    upper: f64,
    edge: &str,
    field: Arguments<'_>,
) -> Result<(), LibraryError> {
    if lower < upper {
        Ok(())
    } else {
        Err(LibraryError::ThresholdOrder {
            what: format!(
                "{field}: slew_lower_threshold_pct_{edge} {lower} is not below slew_upper_threshold_pct_{edge} {upper}"
            ),
        })
    }
}

fn check_thresholds(t: &Thresholds) -> Result<(), LibraryError> {
    for (v, name) in [
        (t.input_rise_pct, "input_threshold_pct_rise"),
        (t.input_fall_pct, "input_threshold_pct_fall"),
        (t.output_rise_pct, "output_threshold_pct_rise"),
        (t.output_fall_pct, "output_threshold_pct_fall"),
        (t.slew_lower_rise_pct, "slew_lower_threshold_pct_rise"),
        (t.slew_lower_fall_pct, "slew_lower_threshold_pct_fall"),
        (t.slew_upper_rise_pct, "slew_upper_threshold_pct_rise"),
        (t.slew_upper_fall_pct, "slew_upper_threshold_pct_fall"),
    ] {
        pct(v, format_args!("{name}"))?;
    }
    let field = format_args!("library");
    lower_below_upper(t.slew_lower_rise_pct, t.slew_upper_rise_pct, "rise", field)?;
    lower_below_upper(t.slew_lower_fall_pct, t.slew_upper_fall_pct, "fall", field)?;
    num(t.slew_derate, format_args!("slew_derate_from_library"))?;
    if t.slew_derate > 0.0 && t.slew_derate <= 1.0 {
        Ok(())
    } else {
        Err(threshold_error(format!(
            "slew_derate_from_library is {}, not in (0, 1]",
            t.slew_derate
        )))
    }
}

/// Checks the thresholds a pin sets, and that its lower and upper slew thresholds, with the
/// library values for the ones it does not set, stay ordered.
fn check_pin_thresholds(
    p: &PinThresholds,
    lib: &Thresholds,
    field: Arguments<'_>,
) -> Result<(), LibraryError> {
    for (v, name) in [
        (p.input_rise_pct, "input_threshold_pct_rise"),
        (p.input_fall_pct, "input_threshold_pct_fall"),
        (p.slew_lower_rise_pct, "slew_lower_threshold_pct_rise"),
        (p.slew_lower_fall_pct, "slew_lower_threshold_pct_fall"),
        (p.slew_upper_rise_pct, "slew_upper_threshold_pct_rise"),
        (p.slew_upper_fall_pct, "slew_upper_threshold_pct_fall"),
        (p.output_rise_pct, "output_threshold_pct_rise"),
        (p.output_fall_pct, "output_threshold_pct_fall"),
    ] {
        if let Some(v) = v {
            pct(v, format_args!("{field}.{name}"))?;
        }
    }
    if let Some(d) = p.slew_derate {
        num(d, format_args!("{field}.slew_derate_from_library"))?;
        if !(d > 0.0 && d <= 1.0) {
            return Err(threshold_error(format!(
                "{field}: slew_derate_from_library is {d}, not in (0, 1]"
            )));
        }
    }
    lower_below_upper(
        p.slew_lower_rise_pct.unwrap_or(lib.slew_lower_rise_pct),
        p.slew_upper_rise_pct.unwrap_or(lib.slew_upper_rise_pct),
        "rise",
        field,
    )?;
    lower_below_upper(
        p.slew_lower_fall_pct.unwrap_or(lib.slew_lower_fall_pct),
        p.slew_upper_fall_pct.unwrap_or(lib.slew_upper_fall_pct),
        "fall",
        field,
    )
}

fn opt_num(v: Option<f64>, field: Arguments<'_>) -> Result<(), LibraryError> {
    v.map_or(Ok(()), |v| num(v, field))
}

/// A limit that is given must be finite and not negative.
fn non_negative(v: Option<f64>, field: Arguments<'_>) -> Result<(), LibraryError> {
    match v {
        Some(x) if !(x.is_finite() && x >= 0.0) => {
            Err(invalid(format!("{field} is negative or not finite")))
        }
        _ => Ok(()),
    }
}

impl Library {
    /// Layers, cells and obstructions in range and ascending, and widths above the default.
    fn check_extra(&self) -> Result<(), LibraryError> {
        let e = &self.extra;
        let wide = e.wrong_way_widths.iter().all(|(l, w)| {
            let layer = self.layers.get(l.index());
            layer.is_some_and(|l| l.kind == crate::library::LayerKind::Routing && *w > l.width)
        });
        if !wide || e.wrong_way_widths.windows(2).any(|w| w[0].0 >= w[1].0) {
            return Err(invalid("extra.wrong_way_widths is not valid"));
        }
        let shapes = e.router_only.iter().all(|(c, list)| {
            let count = self
                .masters
                .get(c.index())
                .map_or(0, |m| m.obstructions.len());
            !list.is_empty()
                && list.iter().all(|&i| (i as usize) < count)
                && list.windows(2).all(|w| w[0] < w[1])
        });
        if !shapes || e.router_only.windows(2).any(|w| w[0].0 >= w[1].0) {
            return Err(invalid("extra.router_only is not valid"));
        }
        Ok(())
    }

    /// The extraction tables: as many metals as routing layers, every table of a metal in
    /// range, every number finite.
    fn check_rcx(&self) -> Result<(), LibraryError> {
        let Some(r) = self.rcx_rules() else {
            return Ok(());
        };
        let routing = self
            .layers
            .iter()
            .filter(|l| l.kind == crate::library::LayerKind::Routing)
            .count();
        if routing != usize::from(r.layer_count) {
            return Err(invalid(format!(
                "rcx_rules: {} metals and {routing} routing layers",
                r.layer_count
            )));
        }
        for t in &r.tables {
            if t.metal == 0 || t.metal > r.layer_count {
                return Err(invalid("rcx_rules: a table of a metal out of range"));
            }
            num(t.width_um, format_args!("rcx_rules.width_um"))?;
            for row in &t.rows {
                for v in [row.dist_um, row.coupling, row.fringe, row.res] {
                    num(v, format_args!("rcx_rules.row"))?;
                }
            }
        }
        Ok(())
    }
}

/// The wire-load models: finite non-negative values, strictly increasing fanouts, ordered area
/// ranges.
fn check_wire_loads(w: &crate::library::WireLoads) -> Result<(), LibraryError> {
    if let Some(u) = w.resistance_unit_ohm
        && !(u.is_finite() && u > 0.0)
    {
        return Err(invalid("wire_loads.resistance_unit_ohm is not positive"));
    }
    for m in &w.models {
        let f = format_args!("wire_loads.{}", m.name);
        for (v, name) in [
            (m.area, "area"),
            (m.capacitance_ff, "capacitance_ff"),
            (m.resistance, "resistance"),
            (m.slope, "slope"),
        ] {
            non_negative(v, format_args!("{f}.{name}"))?;
        }
        for &(_, len) in &m.fanout_length {
            non_negative(Some(len), format_args!("{f}.fanout_length"))?;
        }
        if m.fanout_length.windows(2).any(|p| p[0].0 >= p[1].0) {
            return Err(invalid(format!(
                "{f}.fanout_length fanouts do not increase"
            )));
        }
    }
    for s in &w.selections {
        for r in &s.ranges {
            if !(r.min.is_finite() && r.max.is_finite() && r.min <= r.max) {
                return Err(invalid(format!(
                    "wire_load_selection {} has an empty or non-finite area range",
                    s.name
                )));
            }
        }
    }
    Ok(())
}

fn check_table(t: &Table, field: Arguments<'_>) -> Result<(), LibraryError> {
    for (axis, name) in [(&t.index_1, "index_1"), (&t.index_2, "index_2")] {
        for v in axis {
            num(*v, format_args!("{field}.{name}"))?;
        }
        if axis.windows(2).any(|w| w[0] >= w[1]) {
            return Err(invalid(format!(
                "{field}.{name} is not strictly increasing"
            )));
        }
    }
    for v in &t.values {
        num(*v, format_args!("{field}.values"))?;
    }
    if t.var_1.is_none() {
        // A constant table: no axes and exactly one value.
        if !t.index_1.is_empty() || t.var_2.is_some() || !t.index_2.is_empty() {
            return Err(invalid(format!("{field}: a table without var_1 has axes")));
        }
        if t.values.len() != 1 {
            return Err(invalid(format!(
                "{field}: a constant table needs exactly one value"
            )));
        }
        return Ok(());
    }
    if t.index_1.is_empty() {
        return Err(invalid(format!("{field}.index_1 is empty")));
    }
    if t.var_2.is_some() == t.index_2.is_empty() {
        return Err(invalid(format!("{field}: var_2 and index_2 disagree")));
    }
    let want = t.index_1.len().checked_mul(t.index_2.len().max(1));
    if want != Some(t.values.len()) {
        return Err(invalid(format!("{field}.values has the wrong length")));
    }
    Ok(())
}

fn check_nldm(n: &Nldm, field: Arguments<'_>) -> Result<(), LibraryError> {
    let tables = [
        (&n.cell_rise, "cell_rise"),
        (&n.cell_fall, "cell_fall"),
        (&n.rise_transition, "rise_transition"),
        (&n.fall_transition, "fall_transition"),
        (&n.rise_constraint, "rise_constraint"),
        (&n.fall_constraint, "fall_constraint"),
    ];
    for (t, name) in tables {
        if let Some(t) = t {
            check_table(t, format_args!("{field}.{name}"))?;
        }
    }
    for (w, why, name) in [
        (&n.rise_wave, &n.rise_wave_why, "rise_wave"),
        (&n.fall_wave, &n.fall_wave_why, "fall_wave"),
    ] {
        if let Some(w) = w {
            check_waves(w, format_args!("{field}.{name}"))?;
        }
        // A fitted waveform comes with the reason it is not the first choice.
        if w.as_ref().is_some_and(|w| w.source == WaveSource::Fit) && why.is_none() {
            return Err(invalid(format!(
                "{field}.{name} is a fit and gives no reason"
            )));
        }
        // A failed fit leaves no waveform.
        if w.is_some() && matches!(why, Some(crate::library::WaveAbsent::FitNoSolution { .. })) {
            return Err(invalid(format!(
                "{field}.{name} is present and its fit has no solution"
            )));
        }
        // A waveform from the library has nothing to explain.
        if w.as_ref().is_some_and(|w| w.source == WaveSource::Ccs) && why.is_some() {
            return Err(invalid(format!(
                "{field}.{name} is from the library and gives a reason"
            )));
        }
    }
    Ok(())
}

fn check_axis(a: &[f64], name: &str, field: Arguments<'_>) -> Result<(), LibraryError> {
    if a.is_empty() {
        return Err(invalid(format!("{field}.{name} is empty")));
    }
    for v in a {
        num(*v, format_args!("{field}.{name}"))?;
    }
    if a.windows(2).any(|w| w[0] >= w[1]) {
        return Err(invalid(format!(
            "{field}.{name} is not strictly increasing"
        )));
    }
    Ok(())
}

fn check_waves(w: &DriverWaves, field: Arguments<'_>) -> Result<(), LibraryError> {
    check_axis(&w.slew, "slew", field)?;
    check_axis(&w.load, "load", field)?;
    check_axis(&w.levels, "levels", field)?;
    if w.levels.iter().any(|v| *v <= 0.0 || *v >= 1.0) {
        return Err(invalid(format!("{field}.levels is not inside (0, 1)")));
    }
    for (a, name) in [
        (&w.time, "time"),
        (&w.current, "current"),
        (&w.reference, "reference"),
    ] {
        for v in a {
            num(*v, format_args!("{field}.{name}"))?;
        }
    }
    num(w.swing, format_args!("{field}.swing"))?;
    if w.swing <= 0.0 {
        return Err(invalid(format!("{field}.swing is not positive")));
    }
    let want = w
        .slew
        .len()
        .checked_mul(w.load.len())
        .and_then(|n| n.checked_mul(w.levels.len()));
    if want != Some(w.time.len()) || want != Some(w.current.len()) {
        return Err(invalid(format!(
            "{field}.time or .current has the wrong length"
        )));
    }
    if w.reference.len() != w.slew.len() {
        return Err(invalid(format!(
            "{field}.reference has not one value per slew"
        )));
    }
    Ok(())
}

fn check_var(
    v: FnVar,
    pins: usize,
    has_seq: bool,
    field: Arguments<'_>,
) -> Result<(), LibraryError> {
    match v {
        FnVar::Pin(p) if usize::from(p) >= pins => {
            Err(invalid(format!("{field}: pin {p} out of range")))
        }
        FnVar::State(s) if s >= 2 || !has_seq => {
            Err(invalid(format!("{field}: state variable {s} not allowed")))
        }
        _ => Ok(()),
    }
}

fn check_aig(
    a: &Aig,
    pins: usize,
    has_seq: bool,
    field: Arguments<'_>,
) -> Result<(), LibraryError> {
    for v in &a.vars {
        check_var(*v, pins, has_seq, field)?;
    }
    let first_and = a.vars.len() as u64 + 1;
    let total = first_and + a.ands.len() as u64;
    for (i, lits) in a.ands.iter().enumerate() {
        let node = first_and + i as u64;
        for lit in lits {
            if u64::from(lit >> 1) >= node {
                return Err(invalid(format!("{field}: literal refers to a later node")));
            }
        }
    }
    if u64::from(a.output >> 1) >= total {
        return Err(invalid(format!("{field}: output literal out of range")));
    }
    Ok(())
}

fn check_function(
    f: &Function,
    pins: usize,
    has_seq: bool,
    field: Arguments<'_>,
) -> Result<(), LibraryError> {
    match f {
        Function::TruthTable { vars, bits } => {
            if vars.len() > 6 {
                return Err(invalid(format!(
                    "{field}: more than 6 truth table variables"
                )));
            }
            for v in vars {
                check_var(*v, pins, has_seq, field)?;
            }
            let rows = 1u32 << vars.len();
            if rows < 64 && (bits >> rows) != 0 {
                return Err(invalid(format!("{field}: truth table bits above 2^vars")));
            }
            Ok(())
        }
        Function::Aig(a) => check_aig(a, pins, has_seq, field),
    }
}

fn check_opt_function(
    f: Option<&Function>,
    pins: usize,
    has_seq: bool,
    field: Arguments<'_>,
) -> Result<(), LibraryError> {
    f.map_or(Ok(()), |f| check_function(f, pins, has_seq, field))
}

fn check_clock_gate(
    g: &ClockGate,
    pins: &[MasterPin],
    field: Arguments<'_>,
) -> Result<(), LibraryError> {
    let roles = [
        (Some(g.clock), PinDirection::Input, "clock"),
        (Some(g.enable), PinDirection::Input, "enable"),
        (Some(g.out), PinDirection::Output, "out"),
        (g.test_pin, PinDirection::Input, "test_pin"),
        (g.obs_pin, PinDirection::Output, "obs_pin"),
    ];
    let mut used: Vec<u16> = Vec::new();
    for (pin, dir, name) in roles {
        let Some(i) = pin else { continue };
        let Some(p) = pins.get(usize::from(i)) else {
            return Err(invalid(format!("{field}.{name}: pin index out of range")));
        };
        if p.direction != dir {
            return Err(invalid(format!("{field}.{name}: wrong pin direction")));
        }
        if used.contains(&i) {
            return Err(invalid(format!("{field}.{name}: pin has two roles")));
        }
        used.push(i);
    }
    if g.observability && g.test == GateTest::Absent {
        return Err(invalid(format!(
            "{field}: observability logic without test control"
        )));
    }
    if (g.test == GateTest::Control) == g.latch_based && g.test != GateTest::Absent {
        return Err(invalid(format!(
            "{field}: `control` needs a latch-free cell, `precontrol` and `postcontrol` a latch"
        )));
    }
    Ok(())
}

fn check_seq(
    s: &Sequential,
    master_pins: &[MasterPin],
    field: Arguments<'_>,
) -> Result<(), LibraryError> {
    if (s.kind == SeqKind::ClockGate) != s.clock_gate.is_some() {
        return Err(invalid(format!(
            "{field}: clock gate description and kind disagree"
        )));
    }
    if let Some(g) = &s.clock_gate {
        check_clock_gate(g, master_pins, format_args!("{field}.clock_gate"))?;
    }
    let pins = master_pins.len();
    if s.kind != SeqKind::ClockGate && (s.clocked_on.is_none() || s.next_state.is_none()) {
        return Err(invalid(format!(
            "{field}: a flop or latch needs clocked_on and next_state"
        )));
    }
    check_opt_function(
        s.clocked_on.as_ref(),
        pins,
        true,
        format_args!("{field}.clocked_on"),
    )?;
    check_opt_function(
        s.next_state.as_ref(),
        pins,
        true,
        format_args!("{field}.next_state"),
    )?;
    check_opt_function(s.clear.as_ref(), pins, true, format_args!("{field}.clear"))?;
    check_opt_function(
        s.clocked_on_also.as_ref(),
        pins,
        true,
        format_args!("{field}.clocked_on_also"),
    )?;
    check_opt_function(
        s.preset.as_ref(),
        pins,
        true,
        format_args!("{field}.preset"),
    )?;
    if let Some(r) = &s.scan {
        check_scan(r, s.kind, master_pins, format_args!("{field}.scan"))?;
    }
    Ok(())
}

fn check_scan(
    r: &ScanRoles,
    kind: SeqKind,
    pins: &[MasterPin],
    field: Arguments<'_>,
) -> Result<(), LibraryError> {
    if kind != SeqKind::Flop {
        return Err(invalid(format!("{field}: only a flop has scan roles")));
    }
    let roles = [
        (r.scan_in, PinDirection::Input, "scan_in"),
        (r.scan_enable, PinDirection::Input, "scan_enable"),
        (r.scan_out, PinDirection::Output, "scan_out"),
    ];
    let mut used: Vec<u16> = Vec::new();
    for (i, dir, name) in roles {
        let Some(p) = pins.get(usize::from(i)) else {
            return Err(invalid(format!("{field}.{name}: pin index out of range")));
        };
        if p.direction != dir {
            return Err(invalid(format!("{field}.{name}: wrong pin direction")));
        }
        if used.contains(&i) {
            return Err(invalid(format!("{field}.{name}: pin has two roles")));
        }
        used.push(i);
    }
    check_function(
        &r.functional_next_state,
        pins.len(),
        true,
        format_args!("{field}.functional_next_state"),
    )
}

/// The ports of a pin that must be joined: two or more, ends in order, the last one the end of
/// the shapes.
fn check_ports(p: &MasterPin, field: Arguments<'_>) -> Result<(), LibraryError> {
    let ends = &p.must_join_ports;
    if ends.is_empty() {
        return Ok(());
    }
    if ends.len() < 2
        || ends.windows(2).any(|w| w[0] > w[1])
        || ends.last().is_some_and(|&e| e as usize != p.shapes.len())
    {
        return Err(invalid(format!(
            "{field}.must_join_ports: not two or more ends in order, the last at the end of the shapes"
        )));
    }
    Ok(())
}

fn check_shapes(
    shapes: &[Shape],
    layers: &[Layer],
    field: Arguments<'_>,
) -> Result<(), LibraryError> {
    for s in shapes {
        let Some(l) = layers.get(s.layer.index()) else {
            return Err(invalid(format!("{field}: layer out of range")));
        };
        if let Some(m) = s.mask {
            check_mask(m, l, field)?;
        }
    }
    Ok(())
}

/// A mask number runs from 1 to the mask count of its layer.
fn check_mask(mask: u32, l: &Layer, field: Arguments<'_>) -> Result<(), LibraryError> {
    if mask == 0 || mask > l.mask_count() {
        return Err(invalid(format!(
            "{field}: mask {mask} is not between 1 and the {} mask(s) of layer {}",
            l.mask_count(),
            l.name
        )));
    }
    Ok(())
}

/// Checks the mask counts of the layers, the masks that rules name and the layer mask shift
/// statements.
fn check_masks(lib: &Library) -> Result<(), LibraryError> {
    for l in &lib.layers {
        if l.masks.is_some_and(|n| n < 2) {
            return Err(invalid(format!(
                "layer {}: a mask count is at least 2",
                l.name
            )));
        }
    }
    for (l, r) in lib.layers.iter().zip(&lib.route.layers) {
        let keepout = r.eol_keepout.iter().filter_map(|k| match k.mask {
            Some(KeepOutMask::Number { mask, .. }) => Some(("LEF58_EOLKEEPOUT", mask)),
            _ => None,
        });
        let tables = r
            .routing_spacing_tables
            .iter()
            .filter_map(|t| match t.kind {
                RoutingTableKind::TwoWidths { mask, .. } => mask.map(|m| ("LEF58_SPACINGTABLE", m)),
                _ => None,
            });
        for (rule, mask) in keepout.chain(tables) {
            check_mask(mask, l, format_args!("layer {} {rule}", l.name))?;
        }
    }
    let in_range = |l: &LayerId| l.index() < lib.layers.len();
    for s in &lib.mask_shift {
        if s.layers.is_empty() || !s.layers.iter().all(in_range) {
            return Err(invalid("mask_shift: no layer or a layer out of range"));
        }
    }
    for m in &lib.masters {
        if !m.mask_shift.iter().all(in_range) || m.mask_shift.windows(2).any(|w| w[0] >= w[1]) {
            return Err(invalid(format!(
                "master {}.mask_shift: a layer out of range or not ascending",
                m.name
            )));
        }
    }
    Ok(())
}

/// Checks the vias, via rules and layer rules: layer references in range, numbers finite,
/// tables of the right shape and one rule entry per layer (or none).
fn check_route(lib: &Library) -> Result<(), LibraryError> {
    let r = &lib.route;
    let layers = lib.layers.len();
    let layer = |l: LayerId, f: Arguments<'_>| {
        if l.index() >= layers {
            return Err(invalid(format!("{f}: layer out of range")));
        }
        Ok(())
    };
    if !r.layers.is_empty() && r.layers.len() != layers {
        return Err(invalid(format!(
            "route.layers has {} entries for {layers} layers",
            r.layers.len()
        )));
    }
    for (i, v) in r.vias.iter().enumerate() {
        let f = format_args!("route.vias[{i}] {}", v.name);
        for l in [v.bottom, v.cut, v.top] {
            layer(l, f)?;
        }
        check_shapes(&v.shapes, &lib.layers, f)?;
        let mut cuts = v.shapes.iter().filter(|s| s.layer == v.cut);
        if let Some(first) = cuts.next()
            && cuts.any(|s| s.mask.is_some() != first.mask.is_some())
        {
            return Err(invalid(format!("{f}: only some cuts have a mask")));
        }
        opt_num(v.r_kohm, format_args!("{f}.r_kohm"))?;
    }
    for (i, v) in r.via_rules.iter().enumerate() {
        let f = format_args!("route.via_rules[{i}] {}", v.name);
        for l in &v.layers {
            layer(l.layer, f)?;
            opt_num(l.r_kohm, format_args!("{f}.r_kohm"))?;
        }
        if v.vias.iter().any(|&x| x as usize >= r.vias.len()) {
            return Err(invalid(format!("{f}: via out of range")));
        }
    }
    for (i, l) in r.layers.iter().enumerate() {
        let f = format_args!("route.layers[{i}]");
        for (name, v) in l.reals() {
            num(v, format_args!("{f} {name}"))?;
        }
        for x in l.layer_refs() {
            layer(*x, f)?;
        }
        if l.spacing_tables.iter().any(|t| !t.well_formed()) {
            return Err(invalid(format!("{f}: SPACINGTABLE has the wrong shape")));
        }
        check_layer_rules(l, &r.layers, f)?;
        non_negative(l.thickness_um, format_args!("{f}.thickness_um"))?;
    }
    for (i, n) in r.non_default_rules.iter().enumerate() {
        let f = format_args!("route.non_default_rules[{i}] {}", n.name);
        for x in n
            .layers
            .iter()
            .map(|l| l.layer)
            .chain(n.min_cuts.iter().map(|m| m.0))
        {
            layer(x, f)?;
        }
    }
    Ok(())
}

/// `LEF58_EOLKEEPOUT` and `LEF58_LINEENDGAP`: a lower end of line width below the upper one,
/// and a positive mask.
fn check_keep_outs(l: &crate::library::LayerRules, f: Arguments<'_>) -> Result<(), LibraryError> {
    for k in &l.eol_keepout {
        let c = &k.clauses;
        if c.lower_width.is_some_and(|w| w >= k.eol_width)
            || c.other_eol
                .as_ref()
                .and_then(|o| o.widths)
                .is_some_and(|(a, b)| a >= b)
        {
            return Err(invalid(format!(
                "{f}: LEF58_EOLKEEPOUT has a lower end of line width not below the upper one"
            )));
        }
    }
    if l.line_end_gaps.iter().any(|g| g.mask == Some(0)) {
        return Err(invalid(format!("{f}: LEF58_LINEENDGAP has mask 0")));
    }
    Ok(())
}

/// `LEF58_ENCLOSUREWITHEOL`: a positive mask, at least one spacing, and a cut class that a cut
/// layer has.
fn check_eol_enclosures(
    l: &crate::library::LayerRules,
    all: &[crate::library::LayerRules],
    f: Arguments<'_>,
) -> Result<(), LibraryError> {
    for r in &l.eol_enclosures {
        if r.mask == Some(0)
            || matches!(&r.need, super::rules::EolEnclosureNeed::Spacings(v) if v.is_empty())
        {
            return Err(invalid(format!(
                "{f}: LEF58_ENCLOSUREWITHEOL has mask 0 or no ENCLOSURESPACING"
            )));
        }
        if let Some(n) = &r.cut_class
            && !all
                .iter()
                .any(|o| o.cut_classes.iter().any(|c| c.name == *n))
        {
            return Err(invalid(format!(
                "{f}: LEF58_ENCLOSUREWITHEOL names the cut class {n} of no cut layer"
            )));
        }
    }
    Ok(())
}

/// The numbers and cut classes of the adjacent cut rules of a layer.
fn check_adjacent_cuts(
    l: &crate::library::LayerRules,
    f: Arguments<'_>,
) -> Result<(), LibraryError> {
    let ok = l.adjacent_cuts.iter().all(|a| {
        (2..=4).contains(&a.cuts)
            && a.spacing >= 0
            && a.within >= 0
            && a.cut_class
                .is_none_or(|c| (c as usize) < l.cut_classes.len())
            && a.enclosure
                .is_none_or(|e| e.enclosure >= 0 && e.width.is_none_or(|w| w >= 0))
    });
    if ok {
        Ok(())
    } else {
        Err(invalid(format!(
            "{f}: an adjacent cut rule has a number or a cut class out of range"
        )))
    }
}

/// Checks the shapes that the rule queries rely on: cut class references in range and class
/// names unique, cut tables of the right shape, width tables and corner rows non-empty and
/// ascending, one antenna entry per oxide model with non-empty tables. In a table with a
/// `LAYER` clause the rows and the second class of each pair are classes of the second layer.
fn check_layer_rules(
    l: &crate::library::LayerRules,
    all: &[crate::library::LayerRules],
    f: Arguments<'_>,
) -> Result<(), LibraryError> {
    use super::rules::ascending;
    if let Some(why) = l
        .routing_spacing_tables
        .iter()
        .find_map(super::rules::RoutingSpacingTable::fault)
    {
        return Err(invalid(format!("{f}: LEF58_SPACINGTABLE {why}")));
    }
    let classes = l.cut_classes.len();
    let names: std::collections::BTreeSet<&str> =
        l.cut_classes.iter().map(|c| c.name.as_str()).collect();
    if names.len() != classes {
        return Err(invalid(format!("{f}: a cut class name is given twice")));
    }
    let in_range = |c: u32| (c as usize) < classes;
    let tables_ok = l.cut_spacing_tables.iter().all(|t| {
        let second = match &t.layer {
            Some(s) => all.get(s.layer.index()).map_or(0, |o| o.cut_classes.len()),
            None => classes,
        };
        // `ALL` stands for the cuts of one of the two layers of a `LAYER` table.
        let all = |c: u32| t.layer.is_some() && c == super::rules::CutClassRef::ALL;
        let in_range = |c: u32| in_range(c) || all(c);
        let in_second = |c: u32| (c as usize) < second || all(c);
        let pairs = t
            .center_to_center
            .iter()
            .chain(t.center_and_edge.iter().flat_map(|(_, p)| p.iter()))
            .all(|&(a, b)| in_range(a.class) && in_second(b.class));
        let prl = t.prl.iter().all(|p| {
            p.pairs
                .iter()
                .all(|&(a, b, _)| in_range(a.class) && in_second(b.class))
        });
        let except = t
            .layer
            .as_ref()
            .and_then(|l| l.except_enclosure)
            .is_none_or(|x| x.enclosure >= 0);
        t.well_formed()
            && except
            && t.cols.iter().all(|r| in_range(r.class))
            && t.rows.iter().all(|r| in_second(r.class))
            && pairs
            && prl
    });
    let enc_ok = l
        .cut_enclosure
        .iter()
        .all(|e| e.cut_class.is_none_or(in_range));
    check_adjacent_cuts(l, f)?;
    if !tables_ok || !enc_ok {
        return Err(invalid(format!(
            "{f}: a cut class table has the wrong shape or a cut class is out of range"
        )));
    }
    if l.width_tables
        .iter()
        .any(|t| t.widths.is_empty() || !ascending(t.widths.iter()))
    {
        return Err(invalid(format!(
            "{f}: LEF58_WIDTHTABLE is empty or not ascending"
        )));
    }
    if l.area_rules.iter().any(|r| {
        r.mask == Some(0)
            || r.except_edge_length
                .is_some_and(|e| e.min.is_some_and(|m| m > e.max))
    }) {
        return Err(invalid(format!(
            "{f}: LEF58_AREA has mask 0 or EXCEPTEDGELENGTH lengths not ascending"
        )));
    }
    check_eol_enclosures(l, all, f)?;
    check_keep_outs(l, f)?;
    if l.corner_spacing
        .iter()
        .any(|c| c.rows.is_empty() || !ascending(c.rows.iter().map(|r| r.width)))
    {
        return Err(invalid(format!(
            "{f}: LEF58_CORNERSPACING has no row or rows not ascending"
        )));
    }
    let mut oxides = std::collections::BTreeSet::new();
    for a in &l.antenna {
        if !(1..=32).contains(&a.oxide) || !oxides.insert(a.oxide) {
            return Err(invalid(format!(
                "{f}: antenna oxide model {} out of range or given twice",
                a.oxide
            )));
        }
        if a.tables().iter().any(|(_, t)| t.is_empty()) {
            return Err(invalid(format!("{f}: an antenna table is empty")));
        }
    }
    Ok(())
}

fn check_fit(f: &Fit, field: Arguments<'_>) -> Result<(), LibraryError> {
    for (v, n) in [
        (f.a_ps, "a_ps"),
        (f.b_ps, "b_ps"),
        (f.c, "c"),
        (f.e_ps, "e_ps"),
        (f.rms_ps, "rms_ps"),
        (f.max_ps, "max_ps"),
        (f.slew_lo_ps, "slew_lo_ps"),
        (f.slew_hi_ps, "slew_hi_ps"),
        (f.gain_lo, "gain_lo"),
        (f.gain_hi, "gain_hi"),
    ] {
        num(v, format_args!("{field}.{n}"))?;
    }
    if f.rms_ps < 0.0 {
        return Err(invalid(format!("{field}.rms_ps is negative")));
    }
    if !f.log_term && f.e_ps != 0.0 {
        return Err(invalid(format!("{field}.e_ps is not 0 without a log term")));
    }
    if f.max_ps < f.rms_ps {
        return Err(invalid(format!("{field}.max_ps is below rms_ps")));
    }
    if f.slew_lo_ps > f.slew_hi_ps {
        return Err(invalid(format!("{field}.slew_lo_ps is above slew_hi_ps")));
    }
    if f.gain_lo > f.gain_hi {
        return Err(invalid(format!("{field}.gain_lo is above gain_hi")));
    }
    if f.slew_lo_ps < 0.0 {
        return Err(invalid(format!("{field}.slew_lo_ps is negative")));
    }
    if f.log_term && f.slew_lo_ps <= 0.0 {
        return Err(invalid(format!(
            "{field}: a log term needs slew_lo_ps above 0"
        )));
    }
    if f.slew_hi_ps <= 0.0 && (f.c != 0.0 || f.e_ps != 0.0) {
        return Err(invalid(format!(
            "{field}: a fit without a slew axis has slew terms"
        )));
    }
    Ok(())
}

/// Checks the antenna data of a pin: layers in range, finite non-negative values, one entry per
/// oxide model (1 to 32) and one value per layer in each list.
fn check_pin_antenna(
    a: &crate::library::PinAntenna,
    layers: usize,
    field: Arguments<'_>,
) -> Result<(), LibraryError> {
    for (name, v) in a.reals() {
        num(v, format_args!("{field} {name}"))?;
        if v < 0.0 {
            return Err(invalid(format!("{field}: {name} is negative")));
        }
    }
    if a.layers().any(|l| l.index() >= layers) {
        return Err(invalid(format!("{field}: antenna layer out of range")));
    }
    let unique = |l: &[Option<LayerId>]| {
        let mut seen = std::collections::BTreeSet::new();
        l.iter().all(|x| seen.insert(x.map(LayerId::index)))
    };
    let areas =
        |l: &[crate::library::LayerArea]| unique(&l.iter().map(|a| a.layer).collect::<Vec<_>>());
    let ratios = |l: &[crate::library::LayerRatio]| {
        unique(&l.iter().map(|a| Some(a.layer)).collect::<Vec<_>>())
    };
    let mut ok = areas(&a.diff_area)
        && areas(&a.partial_metal_area)
        && areas(&a.partial_metal_side_area)
        && areas(&a.partial_cut_area);
    let mut oxides = std::collections::BTreeSet::new();
    for m in &a.models {
        ok &= (1..=32).contains(&m.oxide)
            && oxides.insert(m.oxide)
            && areas(&m.gate_area)
            && ratios(&m.max_area_car)
            && ratios(&m.max_side_area_car)
            && ratios(&m.max_cut_car);
    }
    if !ok {
        return Err(invalid(format!(
            "{field}: antenna oxide model out of range or given twice, or a layer given twice in one list"
        )));
    }
    Ok(())
}

/// The pad data of a pin: finite numbers, and only in a cell with I/O data.
fn check_pin_pad(
    p: &crate::library::MasterPin,
    m: &Master,
    pf: &Arguments<'_>,
) -> Result<(), LibraryError> {
    let Some(d) = &p.pad else {
        return Ok(());
    };
    opt_num(d.drive_current_ma, format_args!("{pf}.drive_current_ma"))?;
    non_negative(d.drive_current_ma, format_args!("{pf}.drive_current_ma"))?;
    if let Some(l) = &d.input_voltage {
        for (x, n) in [
            (l.vil, "vil"),
            (l.vih, "vih"),
            (l.vimin, "vimin"),
            (l.vimax, "vimax"),
        ] {
            opt_num(x, format_args!("{pf}.input_voltage.{n}"))?;
        }
    }
    if let Some(l) = &d.output_voltage {
        for (x, n) in [
            (l.vol, "vol"),
            (l.voh, "voh"),
            (l.vomin, "vomin"),
            (l.vomax, "vomax"),
        ] {
            opt_num(x, format_args!("{pf}.output_voltage.{n}"))?;
        }
    }
    if m.io.is_none() {
        return Err(invalid(format!(
            "{pf}: pad data on a cell without I/O data"
        )));
    }
    Ok(())
}

fn check_range(r: Option<(f64, f64)>, field: Arguments<'_>) -> Result<(), LibraryError> {
    if let Some((a, b)) = r {
        num(a, format_args!("{field}.low"))?;
        num(b, format_args!("{field}.high"))?;
    }
    Ok(())
}

/// The low-power data of a master: finite ranges and functions over the pins of the master.
fn check_master_low_power(
    l: &crate::library::MasterLowPower,
    pins: usize,
    has_seq: bool,
    field: &Arguments<'_>,
) -> Result<(), LibraryError> {
    check_range(l.input_range_v, format_args!("{field}.input_range_v"))?;
    check_range(l.output_range_v, format_args!("{field}.output_range_v"))?;
    if let Some(r) = &l.retention_condition {
        check_opt_function(
            r.power_down_function.as_ref(),
            pins,
            has_seq,
            format_args!("{field}.retention_condition.power_down_function"),
        )?;
        check_opt_function(
            r.required_condition.as_ref(),
            pins,
            has_seq,
            format_args!("{field}.retention_condition.required_condition"),
        )?;
    }
    Ok(())
}

/// The supply, related pins, power-down function and low-power data of a pin. A related pin is a
/// pin of the master with a supply of the matching kind.
fn check_pin_low_power(p: &MasterPin, m: &Master, pf: &Arguments<'_>) -> Result<(), LibraryError> {
    let pins = m.pins.len();
    let has_seq = m.seq.is_some();
    let supply_of = |i: u16, what: &str, ok: fn(PgType) -> bool| -> Result<(), LibraryError> {
        let q = m
            .pins
            .get(usize::from(i))
            .ok_or_else(|| invalid(format!("{pf}.{what}: pin index out of range")))?;
        match &q.supply {
            Some(s) if ok(s.pg_type) => Ok(()),
            _ => Err(invalid(format!(
                "{pf}.{what}: pin {i} is not a supply pin of the right type"
            ))),
        }
    };
    if let Some(i) = p.related.power {
        supply_of(i, "related.power", PgType::is_power)?;
    }
    if let Some(i) = p.related.ground {
        supply_of(i, "related.ground", PgType::is_ground)?;
    }
    if let Some(i) = p.related.bias {
        supply_of(i, "related.bias", PgType::is_bias)?;
    }
    if let Some(s) = &p.supply {
        opt_num(s.volts, format_args!("{pf}.supply.volts"))?;
        if let Some(i) = s.related_bias {
            supply_of(i, "supply.related_bias", PgType::is_bias)?;
        }
        check_opt_function(
            s.pg_function.as_ref(),
            pins,
            has_seq,
            format_args!("{pf}.supply.pg_function"),
        )?;
        check_opt_function(
            s.switch_function.as_ref(),
            pins,
            has_seq,
            format_args!("{pf}.supply.switch_function"),
        )?;
    }
    check_opt_function(
        p.power_down.as_ref(),
        pins,
        has_seq,
        format_args!("{pf}.power_down"),
    )?;
    let l = &p.low_power;
    check_range(
        l.input_range_v,
        format_args!("{pf}.low_power.input_range_v"),
    )?;
    check_range(
        l.output_range_v,
        format_args!("{pf}.low_power.output_range_v"),
    )?;
    for (f, n) in [
        (&l.isolation_enable_condition, "isolation_enable_condition"),
        (&l.pg_function, "pg_function"),
        (&l.switch_function, "switch_function"),
    ] {
        check_opt_function(
            f.as_ref(),
            pins,
            has_seq,
            format_args!("{pf}.low_power.{n}"),
        )?;
    }
    Ok(())
}

#[allow(
    clippy::too_many_lines,
    reason = "one check per field of a master and its pins"
)]
fn check_master(m: &Master, lib: &Library) -> Result<(), LibraryError> {
    let field = format_args!("master {}", m.name);
    if m.site.is_some_and(|s| s.index() >= lib.sites.len()) {
        return Err(invalid(format!("{field}: site out of range")));
    }
    opt_num(m.area_um2, format_args!("{field}.area_um2"))?;
    if m.pins.len() > usize::from(u16::MAX) + 1 {
        return Err(invalid(format!("{field}: too many pins")));
    }
    if m.pins.windows(2).any(|w| w[0].name >= w[1].name) {
        return Err(invalid(format!("{field}: pins are not sorted by name")));
    }
    let pins = m.pins.len();
    let has_seq = m.seq.is_some();
    for p in &m.pins {
        let pf = format_args!("{field}.{}", p.name);
        num(p.cap_ff, format_args!("{pf}.cap_ff"))?;
        opt_num(p.rise_cap_ff, format_args!("{pf}.rise_cap_ff"))?;
        opt_num(p.fall_cap_ff, format_args!("{pf}.fall_cap_ff"))?;
        opt_num(p.max_transition_ps, format_args!("{pf}.max_transition_ps"))?;
        opt_num(p.max_cap_ff, format_args!("{pf}.max_cap_ff"))?;
        non_negative(p.max_transition_ps, format_args!("{pf}.max_transition_ps"))?;
        non_negative(p.max_cap_ff, format_args!("{pf}.max_cap_ff"))?;
        non_negative(p.max_fanout, format_args!("{pf}.max_fanout"))?;
        non_negative(p.fanout_load, format_args!("{pf}.fanout_load"))?;
        check_opt_function(
            p.function.as_ref(),
            pins,
            has_seq,
            format_args!("{pf}.function"),
        )?;
        check_opt_function(
            p.three_state.as_ref(),
            pins,
            has_seq,
            format_args!("{pf}.three_state"),
        )?;
        check_shapes(&p.shapes, &lib.layers, pf)?;
        check_ports(p, pf)?;
        check_pin_thresholds(&p.thresholds, &lib.thresholds, pf)?;
        check_pin_pad(p, m, &pf)?;
        check_pin_antenna(&p.antenna, lib.layers.len(), pf)?;
        check_pin_low_power(p, m, &pf)?;
        for (i, g) in p.pulse.min_pulse_width.iter().enumerate() {
            let gf = format_args!("{pf}.pulse.min_pulse_width[{i}]");
            for (v, n) in [(g.high_ps, "high_ps"), (g.low_ps, "low_ps")] {
                opt_num(v, format_args!("{gf}.{n}"))?;
                non_negative(v, format_args!("{gf}.{n}"))?;
            }
        }
        for (i, g) in p.pulse.minimum_period.iter().enumerate() {
            let gf = format_args!("{pf}.pulse.minimum_period[{i}].period_ps");
            opt_num(g.period_ps, gf)?;
            non_negative(g.period_ps, gf)?;
        }
        for (i, a) in p.internal.iter().enumerate() {
            let af = format_args!("{pf}.internal[{i}]");
            for (k, &r) in a.related.iter().enumerate() {
                if usize::from(r) >= pins {
                    return Err(invalid(format!("{af}.related: pin index out of range")));
                }
                if a.related[..k].contains(&r) {
                    return Err(invalid(format!("{af}.related: pin {r} is listed twice")));
                }
            }
            if a.pg_pin.is_some_and(|g| usize::from(g) >= pins) {
                return Err(invalid(format!("{af}.pg_pin: pin index out of range")));
            }
            check_opt_function(a.when.as_ref(), pins, has_seq, format_args!("{af}.when"))?;
            if a.rise.is_none() && a.fall.is_none() {
                return Err(invalid(format!("{af} has neither a rise nor a fall table")));
            }
            for (t, e) in [(&a.rise, "rise"), (&a.fall, "fall")] {
                if let Some(t) = t {
                    check_table(t, format_args!("{af}.{e}"))?;
                }
            }
        }
    }
    check_master_low_power(&m.low_power, pins, has_seq, &field)?;
    opt_num(m.leakage_nw, format_args!("{field}.leakage_nw"))?;
    for (i, s) in m.leakage_states.iter().enumerate() {
        let lf = format_args!("{field}.leakage_states[{i}]");
        num(s.value_nw, format_args!("{lf}.value"))?;
        if s.pg_pin.is_some_and(|g| usize::from(g) >= pins) {
            return Err(invalid(format!("{lf}.pg_pin: pin index out of range")));
        }
        check_function(&s.when, pins, has_seq, lf)?;
    }
    for b in &m.buses {
        if b.pins.iter().any(|&i| usize::from(i) >= pins) {
            return Err(invalid(format!(
                "{field}.{}: bus pin index out of range",
                b.name
            )));
        }
    }
    check_shapes(
        &m.obstructions,
        &lib.layers,
        format_args!("{field}.obstructions"),
    )?;
    if let Some(s) = &m.seq {
        check_seq(s, &m.pins, format_args!("{field}.seq"))?;
    }
    for (i, a) in m.arcs.iter().enumerate() {
        let af = format_args!("{field}.arcs[{i}]");
        if usize::from(a.from) >= pins || usize::from(a.to) >= pins {
            return Err(invalid(format!("{af}: pin index out of range")));
        }
        check_nldm(&a.tables, format_args!("{af}.tables"))?;
        if let Some(fit) = &a.fit {
            if fit.rise.is_none() && fit.fall.is_none() {
                return Err(invalid(format!(
                    "{af}.fit has neither a rise nor a fall fit"
                )));
            }
            for (f, e, sl) in [
                (&fit.rise, "rise", &fit.rise_slew),
                (&fit.fall, "fall", &fit.fall_slew),
            ] {
                match f {
                    Some(f) => check_fit(f, format_args!("{af}.fit.{e}"))?,
                    None if sl.is_some() => {
                        return Err(invalid(format!(
                            "{af}.fit.{e}_slew is set without a {e} fit"
                        )));
                    }
                    None => {}
                }
                if let Some(sl) = sl {
                    let sf = format_args!("{af}.fit.{e}_slew");
                    num(sl.f_ps, format_args!("{sf}.f_ps"))?;
                    num(sl.g_ps, format_args!("{sf}.g_ps"))?;
                    num(sl.k, format_args!("{sf}.k"))?;
                    num(sl.rms_ps, format_args!("{sf}.rms_ps"))?;
                    if sl.rms_ps < 0.0 {
                        return Err(invalid(format!("{sf}.rms_ps is negative")));
                    }
                }
            }
        }
    }
    if m.family.is_some_and(|f| f.index() >= lib.families.len()) {
        return Err(invalid(format!("{field}: family out of range")));
    }
    if m.footprint.index() >= lib.footprints.len() {
        return Err(invalid(format!("{field}: footprint out of range")));
    }
    Ok(())
}

/// Checks a list of groups (families or footprints) against what the masters name.
fn check_groups(
    groups: &[&[craft_core::id::LibCellId]],
    masters: &[Master],
    class_of: impl Fn(&Master) -> Option<u32>,
    what: &str,
) -> Result<(), LibraryError> {
    for (gi, members) in groups.iter().enumerate() {
        if members.is_empty() {
            return Err(invalid(format!("{what} {gi} has no members")));
        }
        if members.windows(2).any(|w| w[0] >= w[1]) {
            return Err(invalid(format!("{what} {gi}: members are not ascending")));
        }
        for m in *members {
            let Some(master) = masters.get(m.index()) else {
                return Err(invalid(format!("{what} {gi}: member out of range")));
            };
            if class_of(master) != u32::try_from(gi).ok() {
                return Err(invalid(format!(
                    "{what} {gi}: member {} names another {what}",
                    master.name
                )));
            }
        }
    }
    if groups.windows(2).any(|w| w[0][0] >= w[1][0]) {
        return Err(invalid(format!("{what}s are not sorted by first member")));
    }
    for (i, m) in masters.iter().enumerate() {
        if let Some(g) = class_of(m) {
            let listed = groups.get(g as usize).is_some_and(|members| {
                u32::try_from(i).is_ok_and(|i| {
                    members
                        .binary_search(&craft_core::id::LibCellId::new(i))
                        .is_ok()
                })
            });
            if !listed {
                return Err(invalid(format!(
                    "master {} is not listed in its {what}",
                    m.name
                )));
            }
        }
    }
    Ok(())
}

impl Library {
    /// The identity of the library: the blake3 of its body bytes, the `body_blake3` field of
    /// the file header.
    ///
    /// Designs and checkpoint hashes name a library by this digest, not by the input hash. The
    /// input hash includes the tool version, so a new tool build gives a new input hash even
    /// when the output bytes are the same. The digest then stays the same and nothing
    /// downstream is invalidated.
    ///
    /// # Errors
    /// Any error of [`Library::validate`], or [`LibraryError::Decode`] if encoding fails.
    pub fn digest(&self) -> Result<[u8; 32], LibraryError> {
        self.validate()?;
        let body = self.body(Vec::new())?;
        Ok(*blake3::hash(&body).as_bytes())
    }

    /// Adds the body to `out`: the library, and after it what its encoding leaves out.
    fn body(&self, out: Vec<u8>) -> Result<Vec<u8>, LibraryError> {
        let out =
            postcard::to_extend(self, out).map_err(|e| LibraryError::Decode(e.to_string()))?;
        super::rc_model::add_tail(self, out)
    }

    /// Checks every rule a well-formed library obeys.
    ///
    /// Both [`encode`] and [`decode`] call this, so the writer never writes bytes the
    /// reader rejects. The first failure is returned.
    ///
    /// # Errors
    /// [`LibraryError::NonFinite`] for a NaN or infinite number, and
    /// [`LibraryError::Invalid`] for `-0.0` and for any broken structural rule: ranges
    /// of indexes and IDs, sort order, function and table shape.
    pub fn validate(&self) -> Result<(), LibraryError> {
        if self.dbu_per_micron == 0 {
            return Err(invalid("dbu_per_micron is zero"));
        }
        if let DelayKind::Unit { delay_ps } = self.delay {
            num(delay_ps, format_args!("delay.delay_ps"))?;
        }
        if self.delay == DelayKind::None
            && let Some(m) = self.masters.iter().find(|m| !m.arcs.is_empty())
        {
            return Err(invalid(format!(
                "master `{}` has an arc in a library without delay data",
                m.name
            )));
        }
        if let Some(r) = &self.ref_slew {
            num(r.ps, format_args!("ref_slew.ps"))?;
            if r.ps <= 0.0 {
                return Err(invalid("ref_slew.ps is not positive"));
            }
        }
        check_thresholds(&self.thresholds)?;
        for (v, name) in [
            (self.design_rules.max_transition_ps, "max_transition_ps"),
            (self.design_rules.max_cap_ff, "max_cap_ff"),
            (self.design_rules.max_fanout, "max_fanout"),
            (self.design_rules.fanout_load, "fanout_load"),
        ] {
            non_negative(v, format_args!("design_rules.{name}"))?;
        }
        check_wire_loads(&self.wire_loads)?;
        self.check_rcx()?;
        if let Some(rc) = &self.rc_model {
            rc.validate(&self.layers)?;
            if self.rcx_rules.is_some() {
                return Err(invalid("rc_model: the library has extraction tables too"));
            }
        }
        self.check_extra()?;
        opt_num(self.nom_voltage_v, format_args!("nom_voltage_v"))?;
        if let Some(u) = &self.source_units {
            for (v, name) in [(u.time_ps, "time_ps"), (u.cap_ff, "cap_ff")] {
                num(v, format_args!("source_units.{name}"))?;
                if v <= 0.0 {
                    return Err(invalid(format!("source_units.{name} is not positive")));
                }
            }
        }
        for l in &self.layers {
            let f = format_args!("layer {}", l.name);
            opt_num(l.r_kohm_per_um, format_args!("{f}.r_kohm_per_um"))?;
            opt_num(l.c_ff_per_um, format_args!("{f}.c_ff_per_um"))?;
            opt_num(l.via_r_kohm, format_args!("{f}.via_r_kohm"))?;
        }
        check_masks(self)?;
        check_route(self)?;
        for o in &self.operating_conditions {
            let f = format_args!("operating_conditions {}", o.name);
            opt_num(o.process, format_args!("{f}.process"))?;
            opt_num(o.temperature_c, format_args!("{f}.temperature_c"))?;
            opt_num(o.voltage_v, format_args!("{f}.voltage_v"))?;
        }
        if self.operating_conditions.iter().enumerate().any(|(i, o)| {
            self.operating_conditions[..i]
                .iter()
                .any(|q| q.name == o.name)
        }) {
            return Err(invalid("operating_conditions: a name is listed twice"));
        }
        if self.masters.windows(2).any(|w| w[0].name >= w[1].name) {
            return Err(invalid(
                "masters are not sorted by name or have a duplicate",
            ));
        }
        for m in &self.masters {
            check_master(m, self)?;
        }
        let families: Vec<&[_]> = self.families.iter().map(|f| f.members.as_slice()).collect();
        check_groups(
            &families,
            &self.masters,
            |m| m.family.map(FamilyId::raw),
            "family",
        )?;
        let footprints: Vec<&[_]> = self
            .footprints
            .iter()
            .map(|f| f.members.as_slice())
            .collect();
        check_groups(
            &footprints,
            &self.masters,
            |m| Some(m.footprint.raw()),
            "footprint",
        )?;
        Ok(())
    }
}

/// Computes the input hash: blake3 over a domain tag, the format version, each input
/// (role byte, length, bytes) in the given order, the knob bytes (length, bytes) and the
/// tool build id (length, bytes).
///
/// The input hash is the build cache key only. It hashes the build inputs, not the output, and
/// it includes the tool build id, so any change to the tool gives a new hash. Paths are never
/// hashed. The identity of a library is [`Library::digest`], the hash of its body.
#[must_use]
pub fn input_hash(inputs: &[(InputRole, &[u8])], knobs: &[u8], tool_version: &str) -> [u8; 32] {
    let mut h = blake3::Hasher::new();
    h.update(INPUT_TAG);
    h.update(&FORMAT_VERSION.to_le_bytes());
    for (role, bytes) in inputs {
        h.update(&[*role as u8]);
        h.update(&(bytes.len() as u64).to_le_bytes());
        h.update(bytes);
    }
    h.update(&(knobs.len() as u64).to_le_bytes());
    h.update(knobs);
    h.update(&(tool_version.len() as u64).to_le_bytes());
    h.update(tool_version.as_bytes());
    *h.finalize().as_bytes()
}

/// Encodes a library into `.sclib` bytes.
///
/// The library is validated first, so the result always decodes.
///
/// The body is serialised straight after the header and the metadata, into the buffer that is
/// returned, and the header is filled in afterwards. The bytes are the same as with a separate
/// body buffer; the peak memory is one copy of the file, not two.
///
/// # Errors
/// Any error of [`Library::validate`], or [`LibraryError::Decode`] if encoding fails.
pub fn encode(lib: &Library, input_hash: [u8; 32], meta: &Meta) -> Result<Vec<u8>, LibraryError> {
    lib.validate()?;
    let meta_bytes = postcard::to_stdvec(meta).map_err(|e| LibraryError::Decode(e.to_string()))?;
    let meta_len = u32::try_from(meta_bytes.len()).map_err(|_| invalid("metadata is too long"))?;
    let mut out = vec![0u8; HEADER_LEN];
    out.extend_from_slice(&meta_bytes);
    let mut out = lib.body(out)?;
    let body = &out[HEADER_LEN + meta_bytes.len()..];
    let body_hash = *blake3::hash(body).as_bytes();
    let body_len = body.len() as u64;
    let mut head = Vec::with_capacity(HEADER_LEN);
    head.extend_from_slice(&MAGIC);
    head.extend_from_slice(&FORMAT_VERSION.to_le_bytes());
    head.extend_from_slice(&input_hash);
    head.extend_from_slice(&body_hash);
    head.extend_from_slice(&body_len.to_le_bytes());
    head.extend_from_slice(&meta_len.to_le_bytes());
    out[..HEADER_LEN].copy_from_slice(&head);
    Ok(out)
}

fn le_u32(b: &[u8]) -> Result<u32, LibraryError> {
    Ok(u32::from_le_bytes(
        b.try_into().map_err(|_| LibraryError::Truncated)?,
    ))
}

fn le_u64(b: &[u8]) -> Result<u64, LibraryError> {
    Ok(u64::from_le_bytes(
        b.try_into().map_err(|_| LibraryError::Truncated)?,
    ))
}

/// Checks the magic, the header length and the version, in that order.
fn check_header(bytes: &[u8]) -> Result<(), LibraryError> {
    if bytes.len() < MAGIC.len() {
        return Err(LibraryError::Truncated);
    }
    if bytes[..8] != MAGIC {
        return Err(LibraryError::BadMagic);
    }
    if bytes.len() < HEADER_LEN {
        return Err(LibraryError::Truncated);
    }
    let found = le_u32(&bytes[8..12])?;
    if found != FORMAT_VERSION {
        return Err(LibraryError::Version { found });
    }
    Ok(())
}

/// Reads into `buf` until it is full or the reader ends. Returns the bytes read.
fn fill(r: &mut impl std::io::Read, buf: &mut [u8]) -> std::io::Result<usize> {
    let mut n = 0;
    while n < buf.len() {
        match r.read(&mut buf[n..]) {
            Ok(0) => break,
            Ok(k) => n += k,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(n)
}

/// Reads the body digest from the header of a `.sclib` file without decoding the body.
///
/// The digest is the `body_blake3` header field, the identity of the library (see
/// [`Library::digest`]). Only the header is read: the magic and the version first, so a
/// longer header of a future version gives the version error, then the rest of the header.
/// The body is neither read nor verified; [`decode`] does that.
///
/// # Errors
/// The outer error is a read error of `r`. The inner one is [`LibraryError::BadMagic`],
/// [`LibraryError::Version`] or [`LibraryError::Truncated`].
pub fn body_digest(mut r: impl std::io::Read) -> std::io::Result<Result<[u8; 32], LibraryError>> {
    let mut head = [0u8; HEADER_LEN];
    let n = fill(&mut r, &mut head[..12])?;
    if n < MAGIC.len() {
        return Ok(Err(LibraryError::Truncated));
    }
    if head[..8] != MAGIC {
        return Ok(Err(LibraryError::BadMagic));
    }
    if n < 12 {
        return Ok(Err(LibraryError::Truncated));
    }
    let found = u32::from_le_bytes([head[8], head[9], head[10], head[11]]);
    if found != FORMAT_VERSION {
        return Ok(Err(LibraryError::Version { found }));
    }
    if fill(&mut r, &mut head[12..])? < HEADER_LEN - 12 {
        return Ok(Err(LibraryError::Truncated));
    }
    let mut digest = [0u8; 32];
    digest.copy_from_slice(&head[44..76]);
    Ok(Ok(digest))
}

/// Decodes `.sclib` bytes into the library, the input hash and the metadata.
///
/// Checks the magic, version, lengths and body hash, decodes and validates the body, and
/// checks that encoding it again gives the same bytes.
///
/// # Errors
/// [`LibraryError::BadMagic`], [`LibraryError::Version`], [`LibraryError::Truncated`],
/// [`LibraryError::BodyHash`], [`LibraryError::Decode`], [`LibraryError::NotCanonical`],
/// or any error of [`Library::validate`].
pub fn decode(bytes: &[u8]) -> Result<(Library, [u8; 32], Meta), LibraryError> {
    check_header(bytes)?;
    let mut input_hash = [0u8; 32];
    input_hash.copy_from_slice(&bytes[12..44]);
    let body_hash = &bytes[44..76];
    let body_len = usize::try_from(le_u64(&bytes[76..84])?).map_err(|_| LibraryError::Truncated)?;
    let meta_len = usize::try_from(le_u32(&bytes[84..88])?).map_err(|_| LibraryError::Truncated)?;
    let rest = &bytes[HEADER_LEN..];
    let total = meta_len
        .checked_add(body_len)
        .ok_or(LibraryError::Truncated)?;
    if rest.len() < total {
        return Err(LibraryError::Truncated);
    }
    if rest.len() > total {
        return Err(LibraryError::NotCanonical);
    }
    let (meta_bytes, body) = rest.split_at(meta_len);
    if blake3::hash(body).as_bytes() != body_hash {
        return Err(LibraryError::BodyHash);
    }
    let meta: Meta =
        postcard::from_bytes(meta_bytes).map_err(|e| LibraryError::Decode(e.to_string()))?;
    // The body matches its hash, so it is intact: a body that does not decode was written in
    // another library layout.
    let (mut lib, rest): (Library, _) =
        postcard::take_from_bytes(body).map_err(|_| LibraryError::Layout)?;
    super::rc_model::read_tail(&mut lib, rest)?;
    lib.validate()?;
    let again = lib.body(Vec::new())?;
    let meta_again = postcard::to_stdvec(&meta).map_err(|e| LibraryError::Decode(e.to_string()))?;
    if again != body || meta_again != meta_bytes {
        return Err(LibraryError::NotCanonical);
    }
    // Each decoded arc owns its records; keep one copy of each distinct record.
    ArcInterner::new().share(&mut lib);
    Ok((lib, input_hash, meta))
}

/// Writes `.sclib` bytes to `path` and makes the file read-only.
///
/// A stale `<path>.tmp` is removed first. The bytes go to `<path>.tmp`, which is synced
/// to disk, set read-only and renamed over `path`; on Unix the parent directory is then
/// synced too. A reader never sees a partial file at `path`. If the call returns `Ok`,
/// the file is complete and read-only, and on Unix the rename has reached the disk.
///
/// # Errors
/// Any I/O error from removing, writing, syncing, changing permissions or renaming.
pub fn write_file(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;

    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    let tmp = std::path::PathBuf::from(tmp);
    match fs::remove_file(&tmp) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    let mut file = fs::File::create_new(&tmp)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    drop(file);
    let mut perms = fs::metadata(&tmp)?.permissions();
    perms.set_readonly(true);
    fs::set_permissions(&tmp, perms)?;
    fs::rename(&tmp, path)?;
    #[cfg(unix)]
    {
        let dir = match path.parent() {
            Some(p) if !p.as_os_str().is_empty() => p,
            _ => Path::new("."),
        };
        fs::File::open(dir)?.sync_all()?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use craft_core::geom::{Point, Rect};
    use craft_core::id::{FamilyId, FootprintId, LayerId, LibCellId, SiteId};

    use super::*;
    use crate::library::EolEnclosureNeed;
    use crate::library::model::*;

    fn table() -> Table {
        Table {
            var_1: Some(TableVar::InputSlewPs),
            index_1: vec![10.0, 20.0],
            var_2: Some(TableVar::LoadFf),
            index_2: vec![1.0, 2.0],
            values: vec![5.0, 6.0, 7.0, 8.0],
        }
    }

    fn fit() -> Fit {
        Fit {
            a_ps: 3.0,
            b_ps: 1.5,
            c: 0.125,
            e_ps: 0.5,
            rms_ps: 0.25,
            max_ps: 0.75,
            samples: 112,
            clamped: 3,
            slew_lo_ps: 10.0,
            slew_hi_ps: 20.0,
            gain_lo: 0.5,
            gain_hi: 4.25,
            log_term: true,
        }
    }

    fn pin(name: &str, dir: PinDirection, function: Option<Function>) -> MasterPin {
        MasterPin {
            must_join_ports: Vec::new(),
            via_in_pin_only: false,
            name: name.into(),
            direction: dir,
            use_: PinUse::Signal,
            cap_ff: if dir == PinDirection::Input { 1.5 } else { 0.0 },
            rise_cap_ff: None,
            fall_cap_ff: None,
            max_transition_ps: None,
            max_cap_ff: Some(100.0),
            max_fanout: None,
            fanout_load: None,
            function,
            three_state: None,
            thresholds: PinThresholds::default(),
            shapes: vec![Shape {
                mask: None,
                layer: LayerId::new(0),
                rect: Rect::new(Point { x: 0, y: 0 }, Point { x: 10, y: 10 }),
            }],
            pad: None,
            antenna: crate::library::PinAntenna::default(),
            internal: Vec::new(),
            supply: None,
            related: crate::library::RelatedPins::default(),
            power_down: None,
            low_power: crate::library::PinLowPower::default(),
            pulse: crate::library::PinPulse::default(),
        }
    }

    fn master(name: &str) -> Master {
        let mut m = master_without_power(name);
        m.pins[1].internal = vec![
            InternalPowerArc {
                related: vec![0],
                when: None,
                pg_pin: Some(0),
                rise: Some(table()),
                fall: Some(table()),
            },
            InternalPowerArc {
                related: Vec::new(),
                when: Some(Function::TruthTable {
                    vars: vec![FnVar::Pin(0)],
                    bits: 0b10,
                }),
                pg_pin: None,
                rise: Some(table()),
                fall: None,
            },
        ];
        m
    }

    fn master_without_power(name: &str) -> Master {
        Master {
            fixed_mask: false,
            mask_shift: Vec::new(),
            name: name.into(),
            class: MasterClass::Core,
            size: Point { x: 460, y: 2720 },
            site: Some(SiteId::new(0)),
            symmetry: Symmetry {
                x: true,
                y: true,
                r90: false,
            },
            area_um2: Some(3.75),
            dont_use: false,
            special: Vec::new(),
            has_liberty: true,
            liberty_footprint: Some("inv".into()),
            vt_class: None,
            estimated: false,
            buses: Vec::new(),
            pins: vec![
                pin("A", PinDirection::Input, None),
                pin(
                    "Y",
                    PinDirection::Output,
                    Some(Function::TruthTable {
                        vars: vec![FnVar::Pin(0)],
                        bits: 0b01,
                    }),
                ),
            ],
            obstructions: vec![],
            seq: None,
            arcs: vec![TimingArc {
                from: 0,
                to: 1,
                kind: ArcKind::Combinational,
                sense: Sense::Negative,
                when: None,
                tables: Arc::new(Nldm {
                    cell_rise: Some(table()),
                    ..Nldm::default()
                }),
                fit: Some(Arc::new(FittedDelay {
                    rise: Some(fit()),
                    fall: Some(fit()),
                    rise_slew: Some(SlewFit {
                        f_ps: 2.0,
                        g_ps: 1.0,
                        k: 0.0,
                        rms_ps: 0.5,
                    }),
                    fall_slew: None,
                })),
                sdf: None,
            }],
            family: Some(FamilyId::new(0)),
            footprint: FootprintId::new(0),
            io: None,
            frame: crate::library::MasterFrame::default(),
            leakage_nw: Some(0.25),
            leakage_states: vec![
                LeakageState {
                    when: Function::TruthTable {
                        vars: vec![FnVar::Pin(0)],
                        bits: 0b10,
                    },
                    value_nw: 0.5,
                    pg_pin: Some(1),
                },
                LeakageState {
                    when: Function::TruthTable {
                        vars: vec![FnVar::Pin(0)],
                        bits: 0b01,
                    },
                    value_nw: 0.125,
                    pg_pin: None,
                },
            ],
            low_power: crate::library::MasterLowPower::default(),
        }
    }

    fn lib() -> Library {
        Library {
            fixed_mask: false,
            mask_shift: Vec::new(),
            rcx_rules: None,
            rc_model: None,
            extra: crate::library::LibraryExtra::default(),
            route: crate::library::RouteRules::default(),
            name: "test".into(),
            dbu_per_micron: 1000,
            manufacturing_grid: 5,
            delay: DelayKind::Liberty,
            thresholds: Thresholds {
                input_rise_pct: 40.0,
                slew_lower_rise_pct: 10.0,
                slew_upper_rise_pct: 90.0,
                slew_derate: 0.5,
                ..Thresholds::default()
            },
            design_rules: crate::library::DesignRules::default(),
            wire_loads: crate::library::WireLoads::default(),
            nom_voltage_v: Some(1.8),
            operating_conditions: Vec::new(),
            default_operating_conditions: None,
            source_units: Some(SourceUnits {
                time_ps: 1000.0,
                cap_ff: 1000.0,
            }),
            ref_slew: Some(RefSlew {
                ps: 68.0,
                source: RefSlewSource::Fo4Inverter {
                    master: "inv".into(),
                },
            }),
            inputs: vec![InputDigest {
                role: InputRole::Liberty,
                blake3: [1; 32],
            }],
            layers: vec![Layer {
                masks: None,
                name: "met1".into(),
                kind: LayerKind::Routing,
                direction: Some(Direction::Horizontal),
                pitch: Point { x: 340, y: 340 },
                offset: Point { x: 170, y: 170 },
                width: 140,
                r_kohm_per_um: Some(0.125),
                c_ff_per_um: Some(0.25),
                via_r_kohm: None,
            }],
            sites: vec![Site {
                name: "unit".into(),
                class: SiteClass::Core,
                size: Point { x: 460, y: 2720 },
                symmetry: Symmetry {
                    x: true,
                    y: false,
                    r90: false,
                },
            }],
            masters: vec![master("inv_1"), master("inv_2")],
            families: vec![Family {
                members: vec![LibCellId::new(0), LibCellId::new(1)],
            }],
            footprints: vec![Footprint {
                members: vec![LibCellId::new(0), LibCellId::new(1)],
            }],
        }
    }

    fn meta() -> Meta {
        Meta {
            tool_version: "test".into(),
            input_paths: vec!["a.lib".into()],
        }
    }

    const HDR: usize = 88;

    #[test]
    fn constant_table_round_trips() {
        let mut l = lib();
        Arc::make_mut(&mut l.masters[0].arcs[0].tables).fall_transition = Some(Table {
            var_1: None,
            index_1: vec![],
            var_2: None,
            index_2: vec![],
            values: vec![0.0],
        });
        let bytes = encode(&l, [7; 32], &meta()).unwrap();
        let (back, _, _) = decode(&bytes).unwrap();
        assert_eq!(back, l);
        assert_eq!(encode(&back, [7; 32], &meta()).unwrap(), bytes);
    }

    #[test]
    fn roundtrip_is_byte_identical() {
        let original = lib();
        let first = encode(&original, [7; 32], &meta()).unwrap();
        let second = encode(&original, [7; 32], &meta()).unwrap();
        assert_eq!(first, second);
        let (back, hash, got_meta) = decode(&first).unwrap();
        assert_eq!(back, original);
        assert_eq!(hash, [7; 32]);
        assert_eq!(got_meta, meta());
    }

    fn waves() -> DriverWaves {
        DriverWaves {
            slew: vec![10.0, 20.0],
            load: vec![1.0, 2.0, 4.0],
            levels: vec![0.1, 0.5, 0.9],
            time: (0..18).map(|i| f64::from(i) * 0.25 + 1.0).collect(),
            current: (0..18).map(|i| 0.5 - f64::from(i) * 0.015_625).collect(),
            reference: vec![0.0, 2.5],
            swing: 0.75,
            source: WaveSource::Ccs,
        }
    }

    fn lib_with_waves() -> Library {
        let mut l = lib();
        let n = Arc::make_mut(&mut l.masters[0].arcs[0].tables);
        n.rise_wave = Some(waves());
        let mut fit = waves();
        fit.source = WaveSource::Fit;
        n.fall_wave = Some(fit);
        n.fall_wave_why = Some(crate::library::WaveAbsent::NoCcs);
        l
    }

    #[test]
    fn driver_waves_round_trip_byte_identical() {
        let original = lib_with_waves();
        let first = encode(&original, [7; 32], &meta()).unwrap();
        assert_eq!(first, encode(&original, [7; 32], &meta()).unwrap());
        let (back, _, _) = decode(&first).unwrap();
        assert_eq!(back, original);
        assert_eq!(encode(&back, [7; 32], &meta()).unwrap(), first);
        let n = &back.masters[0].arcs[0].tables;
        assert_eq!(n.rise_wave.as_ref().unwrap().time, waves().time);
        assert_eq!(n.fall_wave.as_ref().unwrap().source, WaveSource::Fit);
        assert_eq!(n.fall_wave_why, Some(crate::library::WaveAbsent::NoCcs));
        // The waveform is in the body: a library without it has other bytes.
        assert_ne!(first, encode(&lib(), [7; 32], &meta()).unwrap());
    }

    #[test]
    fn bad_driver_waves_are_refused_naming_the_field() {
        type Edit = fn(&mut DriverWaves);
        let cases: [(Edit, &str); 11] = [
            (
                |w| w.slew = vec![20.0, 10.0],
                "rise_wave.slew is not strictly increasing",
            ),
            (|w| w.load.clear(), "rise_wave.load is empty"),
            (
                |w| w.levels = vec![0.1, 0.5, 1.0],
                "rise_wave.levels is not inside (0, 1)",
            ),
            (
                |w| w.levels = vec![0.0, 0.5, 0.9],
                "rise_wave.levels is not inside (0, 1)",
            ),
            (
                |w| {
                    w.time.pop();
                },
                "wrong length",
            ),
            (|w| w.current.push(0.0), "wrong length"),
            (
                |w| {
                    w.reference.pop();
                },
                "not one value per slew",
            ),
            (|w| w.swing = 0.0, "rise_wave.swing is not positive"),
            (|w| w.time[3] = f64::NAN, "rise_wave.time"),
            (|w| w.current[0] = -0.0, "rise_wave.current is -0.0"),
            (|w| w.reference[0] = f64::INFINITY, "rise_wave.reference"),
        ];
        for (edit, want) in cases {
            let mut l = lib_with_waves();
            let n = Arc::make_mut(&mut l.masters[0].arcs[0].tables);
            edit(n.rise_wave.as_mut().unwrap());
            let e = l.validate().unwrap_err();
            assert!(e.to_string().contains(want), "{want}: {e}");
            assert!(encode(&l, [7; 32], &meta()).is_err(), "{want}");
        }
        // A fit without its reason.
        let mut l = lib_with_waves();
        Arc::make_mut(&mut l.masters[0].arcs[0].tables).fall_wave_why = None;
        let e = l.validate().unwrap_err();
        assert!(
            e.to_string()
                .contains("fall_wave is a fit and gives no reason"),
            "{e}"
        );
    }

    #[test]
    fn a_waveform_and_a_failed_fit_do_not_go_together() {
        let mut l = lib_with_waves();
        Arc::make_mut(&mut l.masters[0].arcs[0].tables).fall_wave_why =
            Some(crate::library::WaveAbsent::FitNoSolution { slew: 1, load: 2 });
        let e = l.validate().unwrap_err();
        assert!(
            e.to_string()
                .contains("fall_wave is present and its fit has no solution"),
            "{e}"
        );
        let mut l = lib_with_waves();
        let n = Arc::make_mut(&mut l.masters[0].arcs[0].tables);
        n.fall_wave = None;
        n.fall_wave_why = Some(crate::library::WaveAbsent::FitNoSolution { slew: 1, load: 2 });
        l.validate().unwrap();
        let first = encode(&l, [7; 32], &meta()).unwrap();
        let (back, _, _) = decode(&first).unwrap();
        assert_eq!(
            back.masters[0].arcs[0].tables.fall_wave_why,
            Some(crate::library::WaveAbsent::FitNoSolution { slew: 1, load: 2 })
        );
    }

    #[test]
    fn a_library_waveform_gives_no_reason() {
        let mut l = lib_with_waves();
        Arc::make_mut(&mut l.masters[0].arcs[0].tables).rise_wave_why =
            Some(crate::library::WaveAbsent::CcsRail);
        let e = l.validate().unwrap_err();
        assert!(
            e.to_string()
                .contains("rise_wave is from the library and gives a reason"),
            "{e}"
        );
        // An absent waveform may say why; a fit must.
        let mut l = lib_with_waves();
        let n = Arc::make_mut(&mut l.masters[0].arcs[0].tables);
        n.rise_wave = None;
        n.rise_wave_why = Some(crate::library::WaveAbsent::NoCcs);
        l.validate().unwrap();
    }

    #[test]
    fn normalise_zeros_makes_a_refused_record_valid() {
        let mut w = waves();
        w.current[0] = -0.0;
        w.reference[0] = -0.0;
        w.normalise_zeros();
        assert!(w.current[0].is_sign_positive() && w.reference[0].is_sign_positive());
        let mut l = lib_with_waves();
        Arc::make_mut(&mut l.masters[0].arcs[0].tables).rise_wave = Some(w);
        l.validate().unwrap();
    }

    #[test]
    fn driver_waves_element_count_is_the_packed_size() {
        assert_eq!(waves().elements(), 2 + 3 + 3 + 2 + 18 + 18);
    }

    #[test]
    fn meta_is_outside_body() {
        let l = lib();
        let m2 = Meta {
            tool_version: "other-version".into(),
            ..meta()
        };
        let a = encode(&l, [7; 32], &meta()).unwrap();
        let b = encode(&l, [7; 32], &m2).unwrap();
        assert_ne!(a, b);
        assert_eq!(a[..84], b[..84]);
        let body_a = &a[a.len() - body_len(&a)..];
        let body_b = &b[b.len() - body_len(&b)..];
        assert_eq!(body_a, body_b);
    }

    fn body_len(f: &[u8]) -> usize {
        usize::try_from(u64::from_le_bytes(f[76..84].try_into().unwrap())).unwrap()
    }

    #[test]
    fn scl_codes_are_valid() {
        let mut seen = std::collections::BTreeSet::new();
        for c in CODES {
            assert!(c.code.is_valid() && c.code.as_str().starts_with("SCL"));
            assert!(seen.insert(c.code.as_str()), "duplicate");
            assert!(!c.summary.is_empty() && c.explanation.contains("Severity: error."));
        }
        assert_eq!(CODES.len(), 11);
        let all = [
            SCL0001, SCL0002, SCL0003, SCL0004, SCL0005, SCL0006, SCL0007, SCL0008, SCL0009,
            SCL0010, SCL0011,
        ];
        for code in all {
            assert_eq!(CODES.iter().filter(|c| c.code == code).count(), 1);
        }
    }

    #[test]
    fn digest_is_the_header_body_hash_and_ignores_the_cache_key() {
        let l = lib();
        let a = encode(&l, [7; 32], &meta()).unwrap();
        let other_meta = Meta {
            tool_version: "other".into(),
            ..meta()
        };
        let b = encode(&l, [8; 32], &other_meta).unwrap();
        // Different cache key and metadata, same identity.
        assert_ne!(a[12..44], b[12..44]);
        assert_eq!(a[44..76], b[44..76]);
        assert_eq!(l.digest().unwrap(), a[44..76]);
        let (back, _, _) = decode(&b).unwrap();
        assert_eq!(back.digest().unwrap(), l.digest().unwrap());
        // A different body gives a different identity.
        let mut m = lib();
        m.name = "changed".into();
        assert_ne!(m.digest().unwrap(), l.digest().unwrap());
        let mut bad = lib();
        bad.dbu_per_micron = 0;
        assert!(bad.digest().is_err());
    }

    #[test]
    fn body_digest_matches_library_digest() {
        let l = lib();
        let bytes = encode(&l, [7; 32], &meta()).unwrap();
        let digest = |b: &[u8]| body_digest(b).unwrap();
        assert_eq!(digest(&bytes).unwrap(), l.digest().unwrap());
        // The body is not read: damage to it does not matter here.
        let mut damaged = bytes.clone();
        let last = damaged.len() - 1;
        damaged[last] ^= 1;
        assert_eq!(digest(&damaged).unwrap(), l.digest().unwrap());
        assert_eq!(
            digest(&bytes[..HEADER_LEN - 1]),
            Err(LibraryError::Truncated)
        );
        assert_eq!(digest(&bytes[..4]), Err(LibraryError::Truncated));
        assert_eq!(digest(&bytes[..10]), Err(LibraryError::Truncated));
        let mut bad = bytes.clone();
        bad[0] ^= 1;
        assert_eq!(digest(&bad), Err(LibraryError::BadMagic));
        let mut old = bytes;
        old[8] = 9;
        assert_eq!(digest(&old), Err(LibraryError::Version { found: 9 }));
        // The version is checked before the header length.
        assert_eq!(digest(&old[..12]), Err(LibraryError::Version { found: 9 }));
    }

    #[test]
    fn body_digest_reads_only_the_header() {
        struct Limited(Vec<u8>, usize);
        impl std::io::Read for Limited {
            fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                let n = buf.len().min(self.0.len() - self.1);
                buf[..n].copy_from_slice(&self.0[self.1..self.1 + n]);
                self.1 += n;
                Ok(n)
            }
        }
        let bytes = encode(&lib(), [7; 32], &meta()).unwrap();
        let mut r = Limited(bytes, 0);
        assert!(body_digest(&mut r).unwrap().is_ok());
        assert_eq!(r.1, HEADER_LEN);
    }

    #[test]
    fn corruption_is_detected() {
        let good = encode(&lib(), [7; 32], &meta()).unwrap();
        let mut f = good.clone();
        let last = f.len() - 1;
        f[last] ^= 1;
        assert_eq!(decode(&f).unwrap_err(), LibraryError::BodyHash);
        assert_eq!(
            decode(&good[..good.len() - 1]).unwrap_err(),
            LibraryError::Truncated
        );
        assert_eq!(decode(&good[..5]).unwrap_err(), LibraryError::Truncated);
        assert_eq!(decode(&good[..HDR]).unwrap_err(), LibraryError::Truncated);
        let mut f = good.clone();
        f[..4].copy_from_slice(b"XXXX");
        assert_eq!(decode(&f).unwrap_err(), LibraryError::BadMagic);
        let mut f = good.clone();
        f[8..12].copy_from_slice(&4u32.to_le_bytes());
        assert_eq!(decode(&f).unwrap_err(), LibraryError::Version { found: 4 });
        let mut f = good;
        f.push(0);
        assert_eq!(decode(&f).unwrap_err(), LibraryError::NotCanonical);
    }

    /// A library written before the slew fit had `k` has three numbers per slew fit. Its bytes
    /// are made here by taking `k` out of the encoding; the file is rejected, never read with the
    /// numbers shifted.
    #[test]
    fn a_library_from_before_the_slew_term_is_rejected() {
        let mut f = encode(&lib(), [7; 32], &meta()).unwrap();
        let n = body_len(&f);
        let at = f.len() - n;
        let mut slew = Vec::new();
        for v in [2.0_f64, 1.0, 0.0, 0.5] {
            slew.extend_from_slice(&v.to_le_bytes());
        }
        let pos = f[at..]
            .windows(slew.len())
            .position(|w| w == slew)
            .expect("the slew fit is in the body")
            + at;
        f.drain(pos + 16..pos + 24);
        let body = f[at..].to_vec();
        f[44..76].copy_from_slice(blake3::hash(&body).as_bytes());
        f[76..84].copy_from_slice(&(body.len() as u64).to_le_bytes());
        let e = decode(&f).unwrap_err();
        assert!(
            matches!(e, LibraryError::Layout | LibraryError::NotCanonical),
            "{e:?}"
        );
    }

    #[test]
    fn a_body_with_a_matching_hash_that_does_not_decode_is_another_layout() {
        let mut f = encode(&lib(), [7; 32], &meta()).unwrap();
        let n = body_len(&f);
        let at = f.len() - n;
        f[at..].fill(0xff);
        let hash = *blake3::hash(&f[at..]).as_bytes();
        f[44..76].copy_from_slice(&hash);
        let e = decode(&f).unwrap_err();
        assert_eq!(e, LibraryError::Layout);
        assert_eq!(Diagnostic::from(e.clone()).code(), SCL0011);
        assert_eq!(
            e.to_string(),
            "the library layout of this file differs from the one this sc reads; rebuild it \
             with `siliconcraft lib build`"
        );
    }

    #[test]
    fn nan_is_rejected() {
        let mut l = lib();
        l.masters[0].pins[0].cap_ff = f64::NAN;
        let name = format!(
            "master {}.{}.cap_ff",
            l.masters[0].name, l.masters[0].pins[0].name
        );
        assert_eq!(
            encode(&l, [7; 32], &meta()).unwrap_err(),
            LibraryError::NonFinite { field: name }
        );
        let mut l = lib();
        l.delay = DelayKind::Unit {
            delay_ps: f64::INFINITY,
        };
        assert_eq!(
            encode(&l, [7; 32], &meta()).unwrap_err(),
            LibraryError::NonFinite {
                field: "delay.delay_ps".to_owned()
            }
        );
    }

    #[test]
    fn an_arc_in_a_library_without_delay_data_is_rejected() {
        let mut l = lib();
        l.delay = DelayKind::None;
        let e = encode(&l, [7; 32], &meta()).unwrap_err();
        assert!(
            e.to_string()
                .contains("has an arc in a library without delay data"),
            "{e}"
        );
        for m in &mut l.masters {
            m.arcs.clear();
        }
        let bytes = encode(&l, [7; 32], &meta()).unwrap();
        assert_eq!(decode(&bytes).unwrap().0.delay, DelayKind::None);
    }

    #[test]
    fn non_finite_names_a_table_and_a_fit_field() {
        let field = |l: &Library| encode(l, [7; 32], &meta()).unwrap_err();
        let mut l = lib();
        let name = l.masters[0].name.clone();
        Arc::make_mut(&mut l.masters[0].arcs[0].tables).cell_rise = Some(Table {
            var_1: None,
            index_1: vec![],
            var_2: None,
            index_2: vec![],
            values: vec![f64::NAN],
        });
        assert_eq!(
            field(&l),
            LibraryError::NonFinite {
                field: format!("master {name}.arcs[0].tables.cell_rise.values")
            }
        );
        let mut l = lib();
        Arc::make_mut(l.masters[0].arcs[0].fit.as_mut().unwrap())
            .fall
            .as_mut()
            .unwrap()
            .a_ps = f64::NAN;
        assert_eq!(
            field(&l),
            LibraryError::NonFinite {
                field: format!("master {name}.arcs[0].fit.fall.a_ps")
            }
        );
    }

    /// Builds a file from the raw postcard encoding of `l`, skipping `validate`, with a
    /// correct body hash.
    fn raw_file(l: &Library) -> Vec<u8> {
        let body = postcard::to_stdvec(l).unwrap();
        let meta_bytes = postcard::to_stdvec(&meta()).unwrap();
        let mut out = Vec::new();
        out.extend_from_slice(&MAGIC);
        out.extend_from_slice(&FORMAT_VERSION.to_le_bytes());
        out.extend_from_slice(&[7; 32]);
        out.extend_from_slice(blake3::hash(&body).as_bytes());
        out.extend_from_slice(&(body.len() as u64).to_le_bytes());
        out.extend_from_slice(&u32::try_from(meta_bytes.len()).unwrap().to_le_bytes());
        out.extend_from_slice(&meta_bytes);
        out.extend_from_slice(&body);
        out
    }

    #[test]
    fn validate_rejects_bad_constant_tables() {
        type Mutation = (&'static str, fn(&mut Table));
        let cases: Vec<Mutation> = vec![
            ("empty axes with a var", |t| {
                t.index_1.clear();
                t.index_2.clear();
                t.var_2 = None;
                t.values = vec![1.0];
            }),
            ("constant with two values", |t| {
                *t = Table {
                    var_1: None,
                    index_1: vec![],
                    var_2: None,
                    index_2: vec![],
                    values: vec![1.0, 2.0],
                };
            }),
            ("constant with an axis", |t| {
                *t = Table {
                    var_1: None,
                    index_1: vec![1.0],
                    var_2: None,
                    index_2: vec![],
                    values: vec![1.0],
                };
            }),
            ("constant with a second var", |t| {
                *t = Table {
                    var_1: None,
                    index_1: vec![],
                    var_2: Some(TableVar::LoadFf),
                    index_2: vec![],
                    values: vec![1.0],
                };
            }),
            ("constant with no value", |t| {
                *t = Table {
                    var_1: None,
                    index_1: vec![],
                    var_2: None,
                    index_2: vec![],
                    values: vec![],
                };
            }),
        ];
        for (name, f) in cases {
            let mut l = lib();
            f(Arc::make_mut(&mut l.masters[0].arcs[0].tables)
                .cell_rise
                .as_mut()
                .unwrap());
            let enc = encode(&l, [7; 32], &meta());
            let dec = decode(&raw_file(&l));
            assert!(enc.is_err(), "{name}: encode accepted");
            assert!(dec.is_err(), "{name}: decode accepted");
        }
    }

    #[test]
    #[allow(clippy::too_many_lines, reason = "a table of cases")]
    fn validate_rejects_crafted_bodies() {
        type Mutation = (&'static str, fn(&mut Library));
        let cases: Vec<Mutation> = vec![
            ("neg zero", |l| {
                Arc::make_mut(&mut l.masters[0].arcs[0].tables)
                    .cell_rise
                    .as_mut()
                    .unwrap()
                    .values[0] = -0.0;
            }),
            ("fit rms negative", |l| {
                Arc::make_mut(l.masters[0].arcs[0].fit.as_mut().unwrap())
                    .rise
                    .as_mut()
                    .unwrap()
                    .rms_ps = -1.0;
            }),
            ("fit max below rms", |l| {
                Arc::make_mut(l.masters[0].arcs[0].fit.as_mut().unwrap())
                    .rise
                    .as_mut()
                    .unwrap()
                    .max_ps = 0.1;
            }),
            ("fit slew range", |l| {
                Arc::make_mut(l.masters[0].arcs[0].fit.as_mut().unwrap())
                    .fall
                    .as_mut()
                    .unwrap()
                    .slew_lo_ps = 99.0;
            }),
            ("log term with slew_lo 0", |l| {
                let f = Arc::make_mut(l.masters[0].arcs[0].fit.as_mut().unwrap())
                    .rise
                    .as_mut()
                    .unwrap();
                f.slew_lo_ps = 0.0;
            }),
            ("slew terms without a slew axis", |l| {
                let f = Arc::make_mut(l.masters[0].arcs[0].fit.as_mut().unwrap())
                    .rise
                    .as_mut()
                    .unwrap();
                f.log_term = false;
                f.e_ps = 0.0;
                f.slew_lo_ps = 0.0;
                f.slew_hi_ps = 0.0;
            }),
            ("negative slew_lo", |l| {
                let f = Arc::make_mut(l.masters[0].arcs[0].fit.as_mut().unwrap())
                    .rise
                    .as_mut()
                    .unwrap();
                f.log_term = false;
                f.e_ps = 0.0;
                f.slew_lo_ps = -1.0;
            }),
            ("e without log term", |l| {
                let f = Arc::make_mut(l.masters[0].arcs[0].fit.as_mut().unwrap())
                    .rise
                    .as_mut()
                    .unwrap();
                f.log_term = false;
            }),
            ("fit not finite", |l| {
                Arc::make_mut(l.masters[0].arcs[0].fit.as_mut().unwrap())
                    .fall
                    .as_mut()
                    .unwrap()
                    .c = f64::NAN;
            }),
            ("slew fit rms", |l| {
                Arc::make_mut(l.masters[0].arcs[0].fit.as_mut().unwrap())
                    .rise_slew
                    .as_mut()
                    .unwrap()
                    .rms_ps = -1.0;
            }),
            ("fit without an edge", |l| {
                let f = Arc::make_mut(l.masters[0].arcs[0].fit.as_mut().unwrap());
                f.rise = None;
                f.fall = None;
                f.rise_slew = None;
            }),
            ("slew fit without its edge", |l| {
                let f = Arc::make_mut(l.masters[0].arcs[0].fit.as_mut().unwrap());
                f.fall = None;
                f.fall_slew = f.rise_slew.clone();
            }),
            ("ref slew", |l| l.ref_slew.as_mut().unwrap().ps = 0.0),
            ("arc from", |l| l.masters[0].arcs[0].from = 2),
            ("arc to", |l| l.masters[0].arcs[0].to = 2),
            ("fn pin", |l| {
                l.masters[0].pins[1].function = Some(Function::TruthTable {
                    vars: vec![FnVar::Pin(99)],
                    bits: 1,
                });
            }),
            ("state without seq", |l| {
                l.masters[0].pins[1].function = Some(Function::TruthTable {
                    vars: vec![FnVar::State(0)],
                    bits: 1,
                });
            }),
            ("aig forward", |l| {
                l.masters[0].pins[1].function = Some(Function::Aig(Aig {
                    vars: vec![FnVar::Pin(0)],
                    // node 2 is this and-node; literal 6 is node 3, a later node.
                    ands: vec![[2, 6]],
                    output: 4,
                }));
            }),
            ("aig output", |l| {
                l.masters[0].pins[1].function = Some(Function::Aig(Aig {
                    vars: vec![FnVar::Pin(0)],
                    ands: vec![[2, 3]],
                    output: 6,
                }));
            }),
            ("truth bits", |l| {
                l.masters[0].pins[1].function = Some(Function::TruthTable {
                    vars: vec![FnVar::Pin(0)],
                    bits: 0b100,
                });
            }),
            ("masters order", |l| l.masters.swap(0, 1)),
            ("short table", |l| {
                Arc::make_mut(&mut l.masters[0].arcs[0].tables)
                    .cell_rise
                    .as_mut()
                    .unwrap()
                    .values
                    .pop();
            }),
            ("axis order", |l| {
                Arc::make_mut(&mut l.masters[0].arcs[0].tables)
                    .cell_rise
                    .as_mut()
                    .unwrap()
                    .index_1 = vec![20.0, 10.0];
            }),
            ("family member", |l| {
                l.families[0].members.push(LibCellId::new(7));
            }),
            ("footprint mismatch", |l| {
                l.masters[1].footprint = FootprintId::new(1);
            }),
            ("layer range", |l| {
                l.masters[0].pins[0].shapes[0].layer = LayerId::new(5);
            }),
            ("site range", |l| l.masters[0].site = Some(SiteId::new(3))),
            ("zero dbu", |l| l.dbu_per_micron = 0),
        ];
        for (name, f) in cases {
            let mut l = lib();
            f(&mut l);
            let enc = encode(&l, [7; 32], &meta());
            let dec = decode(&raw_file(&l));
            assert!(enc.is_err(), "{name}: encode accepted");
            assert!(dec.is_err(), "{name}: decode accepted");
            assert_eq!(enc.unwrap_err(), dec.unwrap_err(), "{name}");
        }
        // The specific kinds from the brief.
        let mut l = lib();
        Arc::make_mut(&mut l.masters[0].arcs[0].tables)
            .cell_rise
            .as_mut()
            .unwrap()
            .values[0] = -0.0;
        assert!(matches!(
            decode(&raw_file(&l)).unwrap_err(),
            LibraryError::Invalid { .. }
        ));
    }

    /// `lib()` with a clock gate on master 0: clock `A`, out `Y`, enable `YA`, test `YB` and
    /// observability `YC`. `YD` (input, 5) and `YE` (output, 6) have no role.
    fn gate_lib() -> Library {
        let mut l = lib();
        let m = &mut l.masters[0];
        m.pins.push(pin("YA", PinDirection::Input, None));
        m.pins.push(pin("YB", PinDirection::Input, None));
        m.pins.push(pin("YC", PinDirection::Output, None));
        // Unused pins, one input and one output, so a wrong role is not also a repeated pin.
        m.pins.push(pin("YD", PinDirection::Input, None));
        m.pins.push(pin("YE", PinDirection::Output, None));
        let var = |p| Function::TruthTable {
            vars: vec![FnVar::Pin(p)],
            bits: 0b10,
        };
        m.seq = Some(Sequential {
            kind: SeqKind::ClockGate,
            clocked_on: Some(var(0)),
            next_state: Some(var(2)),
            clear: None,
            preset: None,
            clocked_on_also: None,
            clear_preset_var1: None,
            clear_preset_var2: None,
            clock_gate: Some(ClockGate {
                latch_based: true,
                edge: GateEdge::Rising,
                test: GateTest::BeforeLatch,
                observability: true,
                clock: 0,
                enable: 2,
                out: 1,
                test_pin: Some(3),
                obs_pin: Some(4),
            }),
            scan: None,
        });
        l
    }

    /// A flop with scan roles: scan in `YA` (2), scan enable `YB` (3), scan out `YC` (4).
    fn scan_lib() -> Library {
        let mut l = gate_lib();
        let var = |p| Function::TruthTable {
            vars: vec![FnVar::Pin(p)],
            bits: 0b10,
        };
        l.masters[0].seq = Some(Sequential {
            kind: SeqKind::Flop,
            clocked_on: Some(var(0)),
            next_state: Some(var(5)),
            clear: None,
            preset: None,
            clocked_on_also: None,
            clear_preset_var1: None,
            clear_preset_var2: None,
            clock_gate: None,
            scan: Some(ScanRoles {
                scan_in: 2,
                scan_enable: 3,
                enable_active_high: true,
                scan_out: 4,
                inverted: false,
                functional_next_state: var(5),
                source: super::super::model::ScanSource::TestCell,
            }),
        });
        l
    }

    #[test]
    fn scan_roles_round_trip() {
        let l = scan_lib();
        l.validate().unwrap();
        let bytes = encode(&l, [7; 32], &meta()).unwrap();
        let (back, _, _) = decode(&bytes).unwrap();
        assert_eq!(back.masters[0].seq, l.masters[0].seq);
    }

    #[test]
    fn validate_rejects_bad_scan_roles() {
        type Mutation = (&'static str, fn(&mut Sequential), &'static str);
        let cases: Vec<Mutation> = vec![
            (
                "range",
                |s| s.scan.as_mut().unwrap().scan_in = 99,
                "scan.scan_in: pin index out of range",
            ),
            (
                "scan in is an output",
                |s| s.scan.as_mut().unwrap().scan_in = 4,
                "scan.scan_in: wrong pin direction",
            ),
            (
                "scan out is an input",
                |s| s.scan.as_mut().unwrap().scan_out = 2,
                "scan.scan_out: wrong pin direction",
            ),
            (
                "two roles",
                |s| s.scan.as_mut().unwrap().scan_enable = 2,
                "scan.scan_enable: pin has two roles",
            ),
            (
                "a latch",
                |s| s.kind = SeqKind::Latch,
                "only a flop has scan roles",
            ),
            (
                "function out of range",
                |s| {
                    s.scan.as_mut().unwrap().functional_next_state = Function::TruthTable {
                        vars: vec![FnVar::Pin(99)],
                        bits: 0b10,
                    }
                },
                "scan.functional_next_state",
            ),
        ];
        for (name, f, tail) in cases {
            let mut l = scan_lib();
            f(l.masters[0].seq.as_mut().unwrap());
            let e = l.validate().unwrap_err().to_string();
            assert!(e.contains(tail), "{name}: {e}");
        }
    }

    #[test]
    fn clock_gate_round_trips() {
        let l = gate_lib();
        let bytes = encode(&l, [7; 32], &meta()).unwrap();
        let (back, _, _) = decode(&bytes).unwrap();
        assert_eq!(back.masters[0].seq, l.masters[0].seq);
    }

    /// The two clear and preset values of a flop reach the file and come back, each of the five
    /// kinds, and a file written with other values is a different file.
    #[test]
    fn clear_preset_values_round_trip() {
        use crate::library::ClearPresetValue::{High, Low, NoChange, Toggle, Unknown};
        let mut l = gate_lib();
        let mut digests = Vec::new();
        for (v1, v2) in [
            (None, None),
            (Some(High), Some(Low)),
            (Some(Low), Some(High)),
            (Some(NoChange), Some(Toggle)),
            (Some(Unknown), None),
        ] {
            let s = l.masters[0].seq.as_mut().unwrap();
            s.clear_preset_var1 = v1;
            s.clear_preset_var2 = v2;
            let bytes = encode(&l, [7; 32], &meta()).unwrap();
            let (back, _, _) = decode(&bytes).unwrap();
            let s = back.masters[0].seq.as_ref().unwrap();
            assert_eq!((s.clear_preset_var1, s.clear_preset_var2), (v1, v2));
            digests.push(blake3::hash(&bytes));
        }
        for (i, a) in digests.iter().enumerate() {
            assert!(digests[i + 1..].iter().all(|b| a != b), "{i}");
        }
    }

    #[test]
    fn validate_rejects_bad_clock_gates() {
        type Mutation = (&'static str, fn(&mut ClockGate), &'static str);
        let cases: Vec<Mutation> = vec![
            (
                "clock range",
                |g| g.clock = 9,
                "clock: pin index out of range",
            ),
            (
                "enable range",
                |g| g.enable = 9,
                "enable: pin index out of range",
            ),
            ("out on an input", |g| g.out = 5, "out: wrong pin direction"),
            (
                "clock on an output",
                |g| g.clock = 6,
                "clock: wrong pin direction",
            ),
            (
                "enable on an output",
                |g| g.enable = 6,
                "enable: wrong pin direction",
            ),
            (
                "obs on an input",
                |g| g.obs_pin = Some(5),
                "obs_pin: wrong pin direction",
            ),
            (
                "test on an output",
                |g| g.test_pin = Some(6),
                "test_pin: wrong pin direction",
            ),
            ("two roles", |g| g.enable = 0, "enable: pin has two roles"),
            (
                "control with a latch",
                |g| g.test = GateTest::Control,
                "`control` needs a latch-free cell, `precontrol` and `postcontrol` a latch",
            ),
            (
                "precontrol without a latch",
                |g| g.latch_based = false,
                "`control` needs a latch-free cell, `precontrol` and `postcontrol` a latch",
            ),
            (
                "observability without test",
                |g| g.test = GateTest::Absent,
                "observability logic without test control",
            ),
        ];
        for (name, f, tail) in cases {
            let mut l = gate_lib();
            f(l.masters[0]
                .seq
                .as_mut()
                .unwrap()
                .clock_gate
                .as_mut()
                .unwrap());
            let want = invalid(format!(
                "master {}.seq.clock_gate{}{tail}",
                l.masters[0].name,
                if tail.contains(':') { "." } else { ": " }
            ));
            let enc = encode(&l, [7; 32], &meta());
            let dec = decode(&raw_file(&l));
            assert_eq!(enc.unwrap_err(), want, "{name}: encode");
            assert_eq!(dec.unwrap_err(), want, "{name}: decode");
        }
        // The kind and the description go together.
        let want = invalid(format!(
            "master {}.seq: clock gate description and kind disagree",
            gate_lib().masters[0].name
        ));
        let mut l = gate_lib();
        l.masters[0].seq.as_mut().unwrap().clock_gate = None;
        assert_eq!(encode(&l, [7; 32], &meta()).unwrap_err(), want);
        let mut l = gate_lib();
        l.masters[0].seq.as_mut().unwrap().kind = SeqKind::Latch;
        assert_eq!(encode(&l, [7; 32], &meta()).unwrap_err(), want);
        // A flop or latch has both functions; a clock gate may have none.
        let mut l = gate_lib();
        let q = l.masters[0].seq.as_mut().unwrap();
        q.clocked_on = None;
        q.next_state = None;
        assert!(encode(&l, [7; 32], &meta()).is_ok());
        let q = l.masters[0].seq.as_mut().unwrap();
        q.kind = SeqKind::Latch;
        q.clock_gate = None;
        assert_eq!(
            encode(&l, [7; 32], &meta()).unwrap_err(),
            invalid(format!(
                "master {}.seq: a flop or latch needs clocked_on and next_state",
                l.masters[0].name
            ))
        );
    }

    #[test]
    fn thresholds_round_trip_sclib() {
        let mut l = lib();
        l.masters[0].pins[0].thresholds = PinThresholds {
            input_fall_pct: Some(35.0),
            slew_lower_fall_pct: Some(15.0),
            slew_upper_fall_pct: Some(85.0),
            ..PinThresholds::default()
        };
        let bytes = encode(&l, [7; 32], &meta()).unwrap();
        let (back, _, _) = decode(&bytes).unwrap();
        assert_eq!(back, l);
        assert_eq!(back.thresholds.input_rise_pct.to_bits(), 40.0_f64.to_bits());
        assert_eq!(back.thresholds.slew_derate.to_bits(), 0.5_f64.to_bits());
        assert_eq!(
            back.source_units,
            Some(SourceUnits {
                time_ps: 1000.0,
                cap_ff: 1000.0
            })
        );
        let t = back.masters[0].pins[0].thresholds;
        assert_eq!(t.input_fall_pct, Some(35.0));
        assert_eq!(t.input_rise_pct, None);
        assert_eq!(t.slew_upper_fall_pct, Some(85.0));
        // A library without a Liberty source stores no units.
        let mut none = lib();
        none.source_units = None;
        let (back, _, _) = decode(&encode(&none, [7; 32], &meta()).unwrap()).unwrap();
        assert_eq!(back.source_units, None);
    }

    #[test]
    fn crafted_bad_threshold_rejected_scl0009() {
        type Mutation = (&'static str, fn(&mut Library), &'static str);
        let cases: Vec<Mutation> = vec![
            (
                "input rise zero",
                |l| l.thresholds.input_rise_pct = 0.0,
                "input_threshold_pct_rise is 0, not between 0 and 100",
            ),
            (
                "output fall 100",
                |l| l.thresholds.output_fall_pct = 100.0,
                "output_threshold_pct_fall is 100, not between 0 and 100",
            ),
            (
                "derate above one",
                |l| l.thresholds.slew_derate = 1.5,
                "slew_derate_from_library is 1.5, not in (0, 1]",
            ),
            (
                "derate zero",
                |l| l.thresholds.slew_derate = 0.0,
                "slew_derate_from_library is 0, not in (0, 1]",
            ),
            (
                "pin value out of range",
                |l| l.masters[0].pins[0].thresholds.input_fall_pct = Some(120.0),
                "input_threshold_pct_fall is 120, not between 0 and 100",
            ),
            (
                "pin output threshold out of range",
                |l| l.masters[0].pins[0].thresholds.output_rise_pct = Some(0.0),
                "output_threshold_pct_rise is 0, not between 0 and 100",
            ),
            (
                "pin output fall threshold out of range",
                |l| l.masters[0].pins[0].thresholds.output_fall_pct = Some(100.0),
                "output_threshold_pct_fall is 100, not between 0 and 100",
            ),
            (
                "pin derate above 1",
                |l| l.masters[0].pins[0].thresholds.slew_derate = Some(1.5),
                "slew_derate_from_library is 1.5, not in (0, 1]",
            ),
            (
                "pin derate of 0",
                |l| l.masters[0].pins[0].thresholds.slew_derate = Some(0.0),
                "slew_derate_from_library is 0, not in (0, 1]",
            ),
        ];
        for (name, mutate, what) in cases {
            let mut l = lib();
            mutate(&mut l);
            let e = l.validate().unwrap_err();
            let LibraryError::Threshold { what: got } = &e else {
                panic!("{name}: {e:?}");
            };
            assert!(got.contains(what), "{name}: {got}");
            assert_eq!(Diagnostic::from(e.clone()).code(), SCL0009, "{name}");
            // The writer refuses it, and so does the reader on a file with a correct hash.
            assert_eq!(encode(&l, [7; 32], &meta()).unwrap_err(), e, "{name}");
            assert_eq!(decode(&raw_file(&l)).unwrap_err(), e, "{name}");
        }
    }

    #[test]
    fn buses_round_trip_through_the_file() {
        let mut l = lib();
        l.masters[0].buses = vec![
            crate::library::MasterBus {
                name: "D".into(),
                pins: vec![1, 0],
            },
            crate::library::MasterBus {
                name: "E".into(),
                pins: vec![0],
            },
        ];
        let bytes = encode(&l, [7; 32], &meta()).unwrap();
        let (back, _, _) = decode(&bytes).unwrap();
        assert_eq!(back, l);
        assert_eq!(back.masters[0].buses[0].pins, [1, 0]);
    }

    #[test]
    fn crafted_bus_pin_index_out_of_range_is_rejected() {
        let mut l = lib();
        // The master has two pins: index 2 is out of range.
        l.masters[0].buses = vec![crate::library::MasterBus {
            name: "D".into(),
            pins: vec![0, 2],
        }];
        let e = l.validate().unwrap_err();
        let LibraryError::Invalid { what } = &e else {
            panic!("{e:?}");
        };
        assert!(what.ends_with(".D: bus pin index out of range"), "{what}");
        // The writer refuses it, and so does the reader on a file with a correct hash.
        assert_eq!(encode(&l, [7; 32], &meta()).unwrap_err(), e);
        assert_eq!(decode(&raw_file(&l)).unwrap_err(), e);
    }

    #[test]
    fn crafted_unordered_slew_thresholds_rejected_scl0010() {
        type Mutation = (&'static str, fn(&mut Library), &'static str);
        // `lib()` has lower 20 and upper 80 for fall, lower 10 and upper 90 for rise.
        let cases: Vec<Mutation> = vec![
            (
                "lower above upper",
                |l| l.thresholds.slew_lower_fall_pct = 85.0,
                "slew_lower_threshold_pct_fall 85 is not below slew_upper_threshold_pct_fall 80",
            ),
            (
                "lower equal to upper",
                |l| l.thresholds.slew_lower_fall_pct = 80.0,
                "slew_lower_threshold_pct_fall 80 is not below slew_upper_threshold_pct_fall 80",
            ),
            (
                "lower equal to upper, rise",
                |l| l.thresholds.slew_upper_rise_pct = 10.0,
                "slew_lower_threshold_pct_rise 10 is not below slew_upper_threshold_pct_rise 10",
            ),
            (
                "pin lower above library upper",
                |l| l.masters[0].pins[0].thresholds.slew_lower_rise_pct = Some(95.0),
                "slew_lower_threshold_pct_rise 95 is not below slew_upper_threshold_pct_rise 90",
            ),
            (
                "pin lower equal to library upper",
                |l| l.masters[0].pins[0].thresholds.slew_lower_rise_pct = Some(90.0),
                "slew_lower_threshold_pct_rise 90 is not below slew_upper_threshold_pct_rise 90",
            ),
            (
                "pin upper equal to library lower",
                |l| l.masters[0].pins[0].thresholds.slew_upper_fall_pct = Some(20.0),
                "slew_lower_threshold_pct_fall 20 is not below slew_upper_threshold_pct_fall 20",
            ),
        ];
        for (name, mutate, what) in cases {
            let mut l = lib();
            mutate(&mut l);
            let e = l.validate().unwrap_err();
            let LibraryError::ThresholdOrder { what: got } = &e else {
                panic!("{name}: {e:?}");
            };
            assert!(got.contains(what), "{name}: {got}");
            assert_eq!(Diagnostic::from(e.clone()).code(), SCL0010, "{name}");
            assert_eq!(encode(&l, [7; 32], &meta()).unwrap_err(), e, "{name}");
            assert_eq!(decode(&raw_file(&l)).unwrap_err(), e, "{name}");
        }
        // Just below is valid.
        let mut l = lib();
        l.thresholds.slew_lower_fall_pct = 79.0;
        l.validate().unwrap();
    }

    #[test]
    fn non_finite_threshold_is_scl0007_not_scl0009() {
        let mut l = lib();
        l.thresholds.input_fall_pct = f64::NAN;
        let e = l.validate().unwrap_err();
        assert!(matches!(e, LibraryError::NonFinite { .. }), "{e:?}");
        let mut l = lib();
        l.source_units = Some(SourceUnits {
            time_ps: 0.0,
            cap_ff: 1.0,
        });
        assert!(matches!(
            l.validate().unwrap_err(),
            LibraryError::Invalid { .. }
        ));
    }

    #[test]
    fn validate_accepts_exactly_one_missing_edge() {
        let name = lib().masters[0].name.clone();
        // Rise only, and fall only: valid, and they survive an encode and decode.
        for drop_rise in [false, true] {
            let mut l = lib();
            let f = Arc::make_mut(l.masters[0].arcs[0].fit.as_mut().unwrap());
            if drop_rise {
                f.rise = None;
                f.rise_slew = None;
            } else {
                f.fall = None;
                f.fall_slew = None;
            }
            l.validate().unwrap();
            let bytes = encode(&l, [7; 32], &meta()).unwrap();
            assert_eq!(decode(&bytes).unwrap().0, l);
        }
        // Neither edge: rejected, and the message names the arc.
        let mut l = lib();
        let f = Arc::make_mut(l.masters[0].arcs[0].fit.as_mut().unwrap());
        (f.rise, f.fall, f.rise_slew, f.fall_slew) = (None, None, None, None);
        assert_eq!(
            l.validate().unwrap_err(),
            LibraryError::Invalid {
                what: format!("master {name}.arcs[0].fit has neither a rise nor a fall fit")
            }
        );
        // A slew fit for an edge without a delay fit.
        let mut l = lib();
        let f = Arc::make_mut(l.masters[0].arcs[0].fit.as_mut().unwrap());
        f.fall = None;
        f.fall_slew = f.rise_slew.clone();
        assert_eq!(
            l.validate().unwrap_err(),
            LibraryError::Invalid {
                what: format!("master {name}.arcs[0].fit.fall_slew is set without a fall fit")
            }
        );
    }

    /// A library with one via, one via rule and the rules of its one layer.
    fn route_lib() -> Library {
        use super::super::route::{
            CutSpacing, LayerRules, MinEnclosedArea, RouteRules, Spacing, SpacingRule,
            SpacingTable, ViaDef, ViaRule,
        };
        use super::super::rules::{NdrLayer, NonDefaultRule};
        use craft_core::geom::{Point, Rect};
        let mut l = lib();
        let l0 = LayerId::new(0);
        // The two widths table of the layer names mask 2.
        l.layers[0].masks = Some(2);
        l.route = RouteRules {
            vias: vec![ViaDef {
                name: "v".into(),
                default: true,
                bottom: l0,
                cut: l0,
                top: l0,
                shapes: vec![Shape {
                    mask: None,
                    layer: l0,
                    rect: Rect::new(Point { x: -1, y: -1 }, Point { x: 1, y: 1 }),
                }],
                r_kohm: Some(0.004),
                generated: None,
            }],
            via_rules: vec![ViaRule {
                name: "r".into(),
                generate: false,
                default: false,
                layers: Vec::new(),
                vias: vec![0],
            }],
            layers: vec![LayerRules {
                area_um2: Some(0.08),
                spacing: vec![Spacing {
                    min: 10,
                    rule: SpacingRule::Cut {
                        center_to_center: false,
                        same_net: false,
                        kind: CutSpacing::Layer {
                            layer: l0,
                            stack: true,
                        },
                    },
                }],
                spacing_tables: vec![SpacingTable::ParallelRunLength {
                    lengths: vec![0],
                    widths: vec![0, 30],
                    spacing: vec![14, 28],
                }],
                routing_spacing_tables: routing_tables(),
                min_enclosed_area: vec![MinEnclosedArea {
                    area_um2: 0.14,
                    width: None,
                }],
                ..property_rules(l0)
            }],
            non_default_rules: vec![NonDefaultRule {
                name: "clk".into(),
                hard_spacing: true,
                layers: vec![NdrLayer {
                    layer: l0,
                    width: 20,
                    spacing: Some(30),
                    wire_extension: None,
                }],
                use_vias: vec!["v".into()],
                use_via_rules: Vec::new(),
                min_cuts: vec![(l0, 2)],
            }],
        };
        l
    }

    /// One rule of each kind beyond the classic statements.
    #[allow(clippy::too_many_lines, reason = "one literal rule of each kind")]
    fn property_rules(l0: LayerId) -> crate::library::LayerRules {
        use super::super::route::EnclosureSide;
        use super::super::rules::*;
        let a = CutClassRef {
            class: 0,
            edge: None,
        };
        crate::library::LayerRules {
            eol_enclosures: vec![EolEnclosure {
                eol_width: 40,
                mask: Some(1),
                cut_within: Some(30),
                except_no_cut: Some((50, 70)),
                cut_class: Some("Vx".to_owned()),
                side: Some(EnclosureSide::Below),
                need: EolEnclosureNeed::Spacings(vec![(20, 6)]),
            }],
            area_rules: vec![AreaRule {
                area_um2: 0.02,
                mask: Some(1),
                except_min_width: Some(30),
                except_edge_length: Some(AreaEdgeLength {
                    min: Some(40),
                    max: 90,
                }),
                except_min_size: vec![MinSize {
                    width: 20,
                    length: 50,
                }],
                except_step: Some((60, 10)),
                rect_width: Some(25),
                except_rectangle: true,
            }],
            min_size: vec![MinSize {
                width: 37,
                length: 18,
            }],
            minimum_cut: vec![MinimumCut {
                cuts: 2,
                width: 1805,
                within: Some(1705),
                from: Some(EnclosureSide::Below),
                length: None,
            }],
            antenna: vec![AntennaRules {
                oxide: 1,
                diff_area_ratio: Some(AntennaRatio::Pwl(vec![(0.0, 3.0), (22.5, 408.0)])),
                area_factor: Some(AntennaFactor {
                    value: 1.5,
                    diffuse_only: true,
                }),
                ..AntennaRules::default()
            }],
            lef58_type: Some("NWELL".into()),
            eol_spacing: vec![EolSpacing {
                space: 18,
                eol_width: 25,
                exact_width: false,
                wrong_dir_space: None,
                opposite_width: None,
                within: 20,
                wrong_dir_within: Some(5),
                same_mask: false,
                end_prl: None,
                end_to_end: Some(EolEndToEnd {
                    space: 31,
                    cut_space: None,
                    extension: Some((4, None)),
                    other_end_width: None,
                }),
                length: Some(EolLength::Max(9)),
                parallel_edge: Some(EolParallelEdge {
                    subtract_eol_width: false,
                    space: 25,
                    within: 20,
                    prl: None,
                    min_length: None,
                    two_edges: true,
                    same_metal: false,
                    non_eol_corner_only: false,
                    parallel_same_mask: false,
                }),
                enclose_cut: None,
            }],
            eol_keepout: vec![EolKeepOut {
                mask: None,
                eol_width: 25,
                backward: 0,
                side: 13,
                forward: 31,
                except_within: None,
                corner_only: true,
                clauses: KeepOutClauses {
                    lower_width: Some(11),
                    way: Some(KeepOutWay::WrongWayOnly),
                    except_from: Some(KeepOutEdge::Back),
                    exact_aligned: Some(29),
                    other_eol: Some(KeepOutOtherEol {
                        widths: Some((10, 25)),
                    }),
                    except_same_side: Some((1, 2, 3)),
                    except_no_opposite_side: Some((4, 5, 6)),
                    line_end: Some(KeepOutLineEnd::Spacing(7)),
                    within_cut: Some(KeepOutCut {
                        within: 8,
                        side: None,
                    }),
                    except_eol_spacing: Some(9),
                    except_same_metal: true,
                },
            }],
            line_end_gaps: vec![LineEndGap {
                gap: 12,
                width: 25,
                mask: None,
            }],
            corner_spacing: vec![CornerSpacing {
                corner: CornerKind::Convex {
                    same_mask: false,
                    only: Some(ConvexOnly::CornerOnly(10)),
                    except_eol: None,
                },
                except_same: None,
                rows: vec![CornerSpacingRow {
                    width: 0,
                    spacing: 20,
                    spacing2: None,
                }],
            }],
            width_tables: vec![WidthTable {
                widths: vec![18, 90],
                wrong_direction: false,
                orthogonal: false,
            }],
            pitch: Some(Pitch {
                pitch: 36,
                pitch_y: None,
                first_last: Some(45),
            }),
            right_way_on_grid_only: Some(RightWayOnGridOnly { check_mask: false }),
            rect_only: Some(RectOnly {
                except_non_core_pins: false,
            }),
            cut_classes: vec![CutClass {
                name: "Vx".into(),
                width: 24,
                length: Some(120),
                cuts: Some(4),
            }],
            cut_spacing_tables: vec![CutSpacingTable {
                same_mask: false,
                default: Some(34),
                same: None,
                layer: Some(CutTableLayer {
                    layer: l0,
                    no_stack: true,
                    non_zero_enclosure: false,
                    except_enclosure: Some(crate::library::CutExceptEnclosure {
                        enclosure: 6,
                        side: Some(crate::library::EnclosureSide::Below),
                    }),
                }),
                center_to_center: vec![(a, a)],
                center_and_edge: None,
                prl: None,
                cols: vec![a],
                rows: vec![a],
                entries: vec![CutTableEntry {
                    spacing1: None,
                    spacing2: Some(40),
                }],
            }],
            cut_enclosure: vec![CutEnclosure {
                cut_class: Some(0),
                side: Some(EnclosureSide::Above),
                kind: CutEnclosureKind::Eol {
                    eol_width: 24,
                    min_length: None,
                    eol_only: false,
                    short_edge_on_eol: false,
                    overhang1: 11,
                    overhang2: 0,
                },
                width: None,
            }],
            ..crate::library::LayerRules::default()
        }
    }

    /// One routing spacing table of each form, with invented values in DBU.
    fn routing_tables() -> Vec<crate::library::RoutingSpacingTable> {
        use crate::library::{
            ExactSpanLength, RoutingSpacingTable, RoutingTableKind, SpanAllowance, SpanLengthRow,
            SpanLengthTable, SpanRowEol, TwoWidthsRow,
        };
        let table = |kind| RoutingSpacingTable {
            wrong_direction: false,
            same_mask: false,
            except_eol: Some(7),
            kind,
        };
        vec![
            table(RoutingTableKind::ParallelRunLength {
                lengths: vec![-4, 30],
                widths: vec![0, 11],
                spacing: vec![5, 6, 5, 8],
                except_within: vec![None, Some((2, 3))],
            }),
            table(RoutingTableKind::TwoWidths {
                mask: Some(2),
                rows: vec![
                    TwoWidthsRow {
                        width: 0,
                        prl: None,
                        spacing: vec![4, 6],
                    },
                    TwoWidthsRow {
                        width: 12,
                        prl: Some(-2),
                        spacing: vec![6, 31],
                    },
                ],
            }),
            table(RoutingTableKind::DirectionalSpanLength(SpanLengthTable {
                exact_span_lengths: vec![ExactSpanLength {
                    from: 5,
                    to: 9,
                    prl: Some(-1),
                    spacing: vec![5],
                }],
                prl: vec![-5, 0],
                rows: vec![
                    SpanLengthRow {
                        span_length: 0,
                        allowance: Some(SpanAllowance::Exact(5)),
                        exact_self: None,
                        eol: Some(SpanRowEol::NoExceptEol),
                        spacing: vec![0, 7],
                    },
                    SpanLengthRow {
                        span_length: 9,
                        allowance: Some(SpanAllowance::ToMinSpan(6)),
                        exact_self: Some(5),
                        eol: Some(SpanRowEol::Spacing(8)),
                        spacing: vec![8, 8],
                    },
                ],
            })),
        ]
    }

    #[test]
    #[allow(clippy::too_many_lines, reason = "one case per rejected shape")]
    fn crafted_routing_spacing_tables_rejected() {
        use crate::library::{RoutingTableKind, SpanRowEol};
        type Edit = fn(&mut crate::library::RoutingSpacingTable);
        fn prl(
            t: &mut crate::library::RoutingSpacingTable,
            f: fn(&mut Vec<i32>, &mut Vec<i32>, &mut Vec<i32>),
        ) {
            if let RoutingTableKind::ParallelRunLength {
                lengths,
                widths,
                spacing,
                ..
            } = &mut t.kind
            {
                f(lengths, widths, spacing);
            }
        }
        fn two(
            t: &mut crate::library::RoutingSpacingTable,
            f: fn(&mut Vec<crate::library::TwoWidthsRow>),
        ) {
            if let RoutingTableKind::TwoWidths { rows, .. } = &mut t.kind {
                f(rows);
            }
        }
        fn span(
            t: &mut crate::library::RoutingSpacingTable,
            f: fn(&mut crate::library::SpanLengthTable),
        ) {
            if let RoutingTableKind::DirectionalSpanLength(s) = &mut t.kind {
                f(s);
            }
        }
        let cases: [(usize, &str, Edit); 18] = [
            (0, "has the wrong shape", |t| {
                prl(t, |_, _, s| s.truncate(3));
            }),
            (0, "has run lengths that are not ascending", |t| {
                prl(t, |l, _, _| l.reverse());
            }),
            (0, "has widths that are not ascending", |t| {
                prl(t, |_, w, _| w.reverse());
            }),
            (0, "has values that are negative or decreasing", |t| {
                prl(t, |_, _, s| s[1] = 4);
            }),
            (0, "has values that are negative or decreasing", |t| {
                prl(t, |_, _, s| s[0] = -1);
            }),
            (0, "has a reversed or negative EXCEPTWITHIN range", |t| {
                if let RoutingTableKind::ParallelRunLength { except_within, .. } = &mut t.kind {
                    except_within[1] = Some((3, 2));
                }
            }),
            (0, "has a negative EXCEPTEOL width", |t| {
                t.except_eol = Some(-1);
            }),
            (1, "has the wrong shape", |t| {
                two(t, |r| r[1].spacing.truncate(1));
            }),
            (1, "has widths that are not ascending", |t| {
                two(t, |r| r[0].width = 13);
            }),
            (1, "has run lengths that are not ascending", |t| {
                two(t, |r| r[0].prl = Some(0));
            }),
            (1, "has a negative width or spacing", |t| {
                two(t, |r| r[1].spacing[0] = -3);
            }),
            (1, "has a bad mask clause", |t| t.same_mask = true),
            (2, "has the wrong shape", |t| {
                span(t, |s| s.rows[0].spacing.truncate(1));
            }),
            (2, "has run lengths that are not ascending", |t| {
                span(t, |s| s.prl.reverse());
            }),
            (2, "has span lengths that are not ascending", |t| {
                span(t, |s| s.rows[0].span_length = 10);
            }),
            (2, "has values that are negative or decreasing", |t| {
                span(t, |s| s.rows[1].spacing[1] = 7);
            }),
            (2, "has values that are negative or decreasing", |t| {
                span(t, |s| s.rows[1].eol = Some(SpanRowEol::Spacing(-1)));
            }),
            (2, "has the wrong shape", |t| {
                span(t, |s| s.exact_span_lengths[0].spacing.clear());
            }),
        ];
        assert_eq!(route_lib().validate(), Ok(()));
        // A run length table needs no order down a column.
        let mut l = route_lib();
        prl(
            &mut l.route.layers[0].routing_spacing_tables[0],
            |_, _, s| {
                s[3] = 5;
            },
        );
        assert_eq!(l.validate(), Ok(()));
        for (i, want, edit) in cases {
            let mut l = route_lib();
            edit(&mut l.route.layers[0].routing_spacing_tables[i]);
            let e = l.validate().unwrap_err();
            let want = format!("route.layers[0]: LEF58_SPACINGTABLE {want}");
            assert!(e.to_string().contains(&want), "{want}: {e}");
            assert_eq!(decode(&raw_file(&l)).unwrap_err(), e, "{want}");
        }
    }

    /// `route_lib` with every kind of mask data set.
    fn masked_lib() -> Library {
        use super::super::model::{LayerMaskShift, ShiftClass};
        use super::super::rules::KeepOutMask;
        let mut good = route_lib();
        good.route.vias[0].shapes[0].mask = Some(2);
        good.fixed_mask = true;
        good.mask_shift = vec![LayerMaskShift {
            layers: vec![LayerId::new(0)],
            macro_classes: vec![ShiftClass::EndCap],
        }];
        good.masters[0].fixed_mask = true;
        good.masters[0].mask_shift = vec![LayerId::new(0)];
        good.route.layers[0].eol_keepout[0].mask = Some(KeepOutMask::Number {
            mask: 2,
            two_sides: true,
            same_mask: true,
        });
        good.route.layers[0].cut_spacing_tables[0].same_mask = true;
        good
    }

    #[test]
    fn masks_round_trip() {
        let good = masked_lib();
        let bytes = encode(&good, [7; 32], &meta()).unwrap();
        assert_eq!(decode(&bytes).unwrap().0, good);
    }

    #[test]
    fn crafted_masks_rejected() {
        use super::super::rules::KeepOutMask;
        type Edit = fn(&mut Library);
        let good = masked_lib();
        let cases: &[(&str, Edit)] = &[
            (
                "route.vias[0] v: mask 0 is not between 1 and the 2 mask(s) of layer",
                |l| l.route.vias[0].shapes[0].mask = Some(0),
            ),
            (
                "route.vias[0] v: mask 3 is not between 1 and the 2 mask(s) of layer",
                |l| l.route.vias[0].shapes[0].mask = Some(3),
            ),
            ("mask 2 is not between 1 and the 1 mask(s) of layer", |l| {
                l.layers[0].masks = None;
            }),
            ("a mask count is at least 2", |l| {
                l.layers[0].masks = Some(1);
            }),
            ("a mask count is at least 2", |l| {
                l.layers[0].masks = Some(0);
            }),
            ("LEF58_EOLKEEPOUT: mask 3 is not between", |l| {
                l.route.layers[0].eol_keepout[0].mask = Some(KeepOutMask::Number {
                    mask: 3,
                    two_sides: false,
                    same_mask: false,
                });
            }),
            ("LEF58_EOLKEEPOUT: mask 0 is not between", |l| {
                l.route.layers[0].eol_keepout[0].mask = Some(KeepOutMask::Number {
                    mask: 0,
                    two_sides: false,
                    same_mask: false,
                });
            }),
            ("only some cuts have a mask", |l| {
                let mut s = l.route.vias[0].shapes[0];
                s.mask = None;
                l.route.vias[0].shapes.push(s);
            }),
            ("mask_shift: no layer or a layer out of range", |l| {
                l.mask_shift[0].layers = vec![LayerId::new(99)];
            }),
            ("mask_shift: no layer or a layer out of range", |l| {
                l.mask_shift[0].layers.clear();
            }),
            (".mask_shift: a layer out of range or not ascending", |l| {
                l.masters[0].mask_shift = vec![LayerId::new(99)];
            }),
            (".mask_shift: a layer out of range or not ascending", |l| {
                l.masters[0].mask_shift = vec![LayerId::new(0), LayerId::new(0)];
            }),
        ];
        for (want, edit) in cases {
            let mut l = good.clone();
            edit(&mut l);
            let e = l.validate().unwrap_err();
            assert!(e.to_string().contains(want), "{want}: {e}");
            assert_eq!(decode(&raw_file(&l)).unwrap_err(), e, "{want}");
        }
    }

    /// A shape of a pin or an obstruction is checked like one of a via.
    #[test]
    fn crafted_masks_of_cell_shapes_rejected() {
        type Edit = fn(&mut Library);
        let good = masked_lib();
        for edit in [
            (|l| l.masters[0].pins[0].shapes[0].mask = Some(3)) as Edit,
            |l| {
                let s = l.masters[0].pins[0].shapes[0];
                l.masters[0].obstructions = vec![s];
                l.masters[0].obstructions[0].mask = Some(3);
            },
        ] {
            let mut l = good.clone();
            edit(&mut l);
            let e = l.validate().unwrap_err();
            assert!(e.to_string().contains("mask 3 is not between"), "{e}");
        }
    }

    #[test]
    fn the_ports_of_a_pin_round_trip_and_crafted_ends_are_rejected() {
        let mut good = masked_lib();
        let s = good.masters[0].pins[0].shapes[0];
        good.masters[0].pins[0].shapes = vec![s, s];
        good.masters[0].pins[0].must_join_ports = vec![1, 2];
        let bytes = encode(&good, [7; 32], &meta()).unwrap();
        assert_eq!(decode(&bytes).unwrap().0, good);
        for ends in [vec![2], vec![2, 1], vec![1, 3], vec![1, 1]] {
            let mut l = good.clone();
            l.masters[0].pins[0].must_join_ports.clone_from(&ends);
            let e = l.validate().unwrap_err();
            assert!(e.to_string().contains("must_join_ports"), "{ends:?}: {e}");
        }
    }

    #[test]
    fn route_rules_round_trip() {
        let l = route_lib();
        let bytes = encode(&l, [7; 32], &meta()).unwrap();
        assert_eq!(decode(&bytes).unwrap().0, l);
    }

    #[test]
    #[allow(clippy::too_many_lines, reason = "one case per rule of the check")]
    fn crafted_route_rules_rejected() {
        use super::super::route::{CutSpacing, LayerRules, SpacingRule, SpacingTable};
        type Mutation = (&'static str, fn(&mut Library));
        let cases: Vec<Mutation> = vec![
            ("route.vias[0] v: layer out of range", |l| {
                l.route.vias[0].cut = LayerId::new(9);
            }),
            ("route.vias[0] v: layer out of range", |l| {
                l.route.vias[0].shapes[0].layer = LayerId::new(9);
            }),
            ("route.via_rules[0] r: via out of range", |l| {
                l.route.via_rules[0].vias[0] = 1;
            }),
            ("route.layers[0]: layer out of range", |l| {
                if let SpacingRule::Cut {
                    kind: CutSpacing::Layer { layer, .. },
                    ..
                } = &mut l.route.layers[0].spacing[0].rule
                {
                    *layer = LayerId::new(9);
                }
            }),
            ("route.layers[0]: SPACINGTABLE has the wrong shape", |l| {
                l.route.layers[0].spacing_tables[0] = SpacingTable::ParallelRunLength {
                    lengths: vec![0],
                    widths: vec![0, 30],
                    spacing: vec![14],
                };
            }),
            ("route.layers has 2 entries for 1 layers", |l| {
                l.route.layers.push(LayerRules::default());
            }),
            ("route.layers[0] AREA is -0.0", |l| {
                l.route.layers[0].area_um2 = Some(-0.0);
            }),
            ("route.layers[0] MINENCLOSEDAREA", |l| {
                l.route.layers[0].min_enclosed_area[0].area_um2 = f64::NAN;
            }),
            ("route.vias[0] v.r_kohm", |l| {
                l.route.vias[0].r_kohm = Some(f64::INFINITY);
            }),
            (
                "route.layers[0]: a cut class table has the wrong shape",
                |l| {
                    l.route.layers[0].cut_spacing_tables[0].entries.clear();
                },
            ),
            (
                "route.layers[0]: a cut class table has the wrong shape",
                |l| {
                    l.route.layers[0].cut_spacing_tables[0].rows[0].class = 1;
                },
            ),
            ("cut class is out of range", |l| {
                l.route.layers[0].cut_enclosure[0].cut_class = Some(1);
            }),
            ("route.layers[0]: a cut class name is given twice", |l| {
                let c = l.route.layers[0].cut_classes[0].clone();
                l.route.layers[0].cut_classes.push(c);
            }),
            ("route.layers[0]: layer out of range", |l| {
                if let Some(t) = l.route.layers[0].cut_spacing_tables[0].layer.as_mut() {
                    t.layer = LayerId::new(9);
                }
            }),
            ("LEF58_ENCLOSUREWITHEOL has mask 0", |l| {
                l.route.layers[0].eol_enclosures[0].mask = Some(0);
            }),
            ("LEF58_ENCLOSUREWITHEOL has mask 0", |l| {
                l.route.layers[0].eol_enclosures[0].need = EolEnclosureNeed::Spacings(Vec::new());
            }),
            ("names the cut class none of no cut layer", |l| {
                l.route.layers[0].eol_enclosures[0].cut_class = Some("none".to_owned());
            }),
            (
                "LEF58_EOLKEEPOUT has a lower end of line width not below",
                |l| l.route.layers[0].eol_keepout[0].clauses.lower_width = Some(25),
            ),
            (
                "LEF58_EOLKEEPOUT has a lower end of line width not below",
                |l| {
                    l.route.layers[0].eol_keepout[0].clauses.other_eol =
                        Some(super::super::rules::KeepOutOtherEol {
                            widths: Some((25, 25)),
                        });
                },
            ),
            ("LEF58_LINEENDGAP has mask 0", |l| {
                l.route.layers[0].line_end_gaps[0].mask = Some(0);
            }),
            ("LEF58_AREA has mask 0", |l| {
                l.route.layers[0].area_rules[0].mask = Some(0);
            }),
            ("LEF58_AREA has mask 0", |l| {
                if let Some(e) = l.route.layers[0].area_rules[0].except_edge_length.as_mut() {
                    e.min = Some(91);
                }
            }),
            ("route.layers[0] LEF58_AREA is -0.0", |l| {
                l.route.layers[0].area_rules[0].area_um2 = -0.0;
            }),
            ("LEF58_WIDTHTABLE is empty or not ascending", |l| {
                l.route.layers[0].width_tables[0].widths = vec![90, 18];
            }),
            ("LEF58_CORNERSPACING has no row", |l| {
                l.route.layers[0].corner_spacing[0].rows.clear();
            }),
            ("antenna oxide model 0 out of range", |l| {
                l.route.layers[0].antenna[0].oxide = 0;
            }),
            ("antenna oxide model 1 out of range or given twice", |l| {
                let a = l.route.layers[0].antenna[0].clone();
                l.route.layers[0].antenna.push(a);
            }),
            ("an antenna table is empty", |l| {
                l.route.layers[0].antenna[0].diff_area_ratio =
                    Some(crate::library::AntennaRatio::Pwl(Vec::new()));
            }),
            ("route.layers[0] ANTENNAAREAFACTOR", |l| {
                if let Some(f) = l.route.layers[0].antenna[0].area_factor.as_mut() {
                    f.value = f64::NAN;
                }
            }),
            ("route.non_default_rules[0] clk: layer out of range", |l| {
                l.route.non_default_rules[0].min_cuts[0].0 = LayerId::new(3);
            }),
        ];
        for (want, mutate) in cases {
            let mut l = route_lib();
            mutate(&mut l);
            let e = l.validate().unwrap_err();
            assert!(e.to_string().contains(want), "{want}: {e}");
            // The reader rejects the same body.
            assert_eq!(decode(&raw_file(&l)).unwrap_err(), e, "{want}");
        }
    }

    #[test]
    fn cut_table_rows_are_classes_of_the_second_layer() {
        use crate::library::{CutClass, LayerRules};
        let mut l = route_lib();
        let mut second = l.layers[0].clone();
        second.name = "second".into();
        l.layers.push(second);
        let class = |n: &str| CutClass {
            name: n.into(),
            width: 24,
            length: None,
            cuts: None,
        };
        l.route.layers.push(LayerRules {
            cut_classes: vec![class("x"), class("y"), class("z")],
            ..LayerRules::default()
        });
        let t = &mut l.route.layers[0].cut_spacing_tables[0];
        t.layer.as_mut().unwrap().layer = LayerId::new(1);
        t.rows[0].class = 2;
        t.center_to_center = vec![(t.cols[0], t.rows[0])];
        l.validate().unwrap();
        l.route.layers[0].cut_spacing_tables[0].rows[0].class = 3;
        let e = l.validate().unwrap_err();
        assert!(
            e.to_string()
                .contains("a cut class table has the wrong shape or a cut class is out of range"),
            "{e}"
        );
        l.route.layers[0].cut_spacing_tables[0].rows[0].class = 2;
        l.route.layers[0].cut_spacing_tables[0].cols[0].class = 1;
        // A column is a class of the own layer, which has fewer classes here.
        let e = l.validate().unwrap_err();
        assert!(
            e.to_string()
                .contains("a cut class table has the wrong shape or a cut class is out of range"),
            "{e}"
        );
        // A second layer the library does not have is refused as a layer out of range.
        l.route.layers[0].cut_spacing_tables[0].cols[0].class = 0;
        l.validate().unwrap();
        l.route.layers[0].cut_spacing_tables[0]
            .layer
            .as_mut()
            .unwrap()
            .layer = LayerId::new(7);
        let e = l.validate().unwrap_err();
        assert!(e.to_string().contains("layer out of range"), "{e}");
    }

    #[test]
    fn the_class_all_is_of_a_cut_table_with_a_layer_only() {
        use crate::library::CutClassRef;
        let mut l = route_lib();
        let t = &mut l.route.layers[0].cut_spacing_tables[0];
        t.rows[0].class = CutClassRef::ALL;
        t.cols[0].class = CutClassRef::ALL;
        assert!(t.layer.is_some());
        l.validate().unwrap();
        l.route.layers[0].cut_spacing_tables[0].layer = None;
        let e = l.validate().unwrap_err();
        assert!(e.to_string().contains("a cut class is out of range"), "{e}");
    }

    #[test]
    fn except_enclosure_of_a_cut_table_round_trips_and_is_not_negative() {
        let mut l = route_lib();
        let of = |l: &Library| {
            l.route.layers[0].cut_spacing_tables[0]
                .layer
                .as_ref()
                .unwrap()
                .except_enclosure
        };
        assert_eq!(of(&decode(&raw_file(&l)).unwrap().0), of(&l));
        assert_eq!(of(&l).map(|x| x.enclosure), Some(6));
        l.route.layers[0].cut_spacing_tables[0]
            .layer
            .as_mut()
            .unwrap()
            .except_enclosure
            .as_mut()
            .unwrap()
            .enclosure = -1;
        let e = l.validate().unwrap_err();
        assert!(e.to_string().contains("a cut class table has"), "{e}");
    }

    #[test]
    fn an_adjacent_cut_rule_round_trips_and_is_in_range() {
        use crate::library::{AdjacentCuts, AdjacentEnclosure};
        type Break = fn(&mut AdjacentCuts);
        let mut l = route_lib();
        let rule = AdjacentCuts {
            spacing: 7,
            center_to_center: false,
            cuts: 2,
            within: 9,
            except_same_pg: true,
            enclosure: Some(AdjacentEnclosure {
                side: None,
                enclosure: 3,
                any_cut: true,
                except_same_metal: false,
                mask: Some(1),
                width: Some(5),
            }),
            cut_class: Some(0),
            to_all: true,
            prl: None,
        };
        l.route.layers[0].adjacent_cuts.push(rule.clone());
        assert_eq!(
            decode(&raw_file(&l)).unwrap().0.route.layers[0].adjacent_cuts,
            std::slice::from_ref(&rule)
        );
        let bad: [Break; 5] = [
            |r| r.cuts = 5,
            |r| r.spacing = -1,
            |r| r.within = -1,
            |r| r.cut_class = Some(9),
            |r| r.enclosure.as_mut().unwrap().enclosure = -1,
        ];
        for f in bad {
            let mut r = rule.clone();
            f(&mut r);
            l.route.layers[0].adjacent_cuts = vec![r];
            let e = l.validate().unwrap_err();
            assert!(e.to_string().contains("an adjacent cut rule has"), "{e}");
        }
    }

    #[test]
    fn pin_antenna_and_thickness_round_trip_and_are_validated() {
        use crate::library::{LayerArea, LayerRatio, PinAntenna, PinAntennaModel};
        type Mutation = (&'static str, fn(&mut Library));
        let l0 = LayerId::new(0);
        let area = |layer: Option<LayerId>, a: f64| LayerArea { layer, area_um2: a };
        let good = PinAntenna {
            diff_area: vec![area(None, 0.4), area(Some(l0), 0.5)],
            partial_metal_area: vec![area(Some(l0), 1.5)],
            partial_metal_side_area: vec![area(Some(l0), 2.5)],
            partial_cut_area: vec![area(None, 0.25)],
            models: vec![
                PinAntennaModel {
                    oxide: 1,
                    gate_area: vec![area(None, 0.2475)],
                    max_area_car: vec![LayerRatio {
                        layer: l0,
                        ratio: 50.0,
                    }],
                    max_side_area_car: Vec::new(),
                    max_cut_car: Vec::new(),
                },
                PinAntennaModel::new(2),
            ],
        };
        let mut l = lib();
        l.masters[0].pins[0].antenna = good.clone();
        l.validate().unwrap();
        let bytes = encode(&l, [7; 32], &meta()).unwrap();
        assert_eq!(decode(&bytes).unwrap().0.masters[0].pins[0].antenna, good);

        let mut t = route_lib();
        t.route.layers[0].thickness_um = Some(0.36);
        t.validate().unwrap();
        let bytes = encode(&t, [7; 32], &meta()).unwrap();
        assert_eq!(
            decode(&bytes).unwrap().0.route.layers[0].thickness_um,
            Some(0.36)
        );

        let cases: [Mutation; 8] = [
            ("antenna layer out of range", |l| {
                l.masters[0].pins[0].antenna.diff_area[1].layer = Some(LayerId::new(9));
            }),
            ("ANTENNAGATEAREA is negative", |l| {
                l.masters[0].pins[0].antenna.models[0].gate_area[0].area_um2 = -1.0;
            }),
            ("ANTENNADIFFAREA", |l| {
                l.masters[0].pins[0].antenna.diff_area[0].area_um2 = f64::NAN;
            }),
            ("ANTENNAMAXAREACAR is -0.0", |l| {
                l.masters[0].pins[0].antenna.models[0].max_area_car[0].ratio = -0.0;
            }),
            ("antenna oxide model out of range or given twice", |l| {
                l.masters[0].pins[0].antenna.models[0].oxide = 0;
            }),
            ("antenna oxide model out of range or given twice", |l| {
                l.masters[0].pins[0].antenna.models[0].oxide = 2;
            }),
            ("a layer given twice in one list", |l| {
                let a = l.masters[0].pins[0].antenna.diff_area[0].clone();
                l.masters[0].pins[0].antenna.diff_area.push(a);
            }),
            ("thickness_um is negative or not finite", |l| {
                l.route.layers[0].thickness_um = Some(-0.1);
            }),
        ];
        for (want, mutate) in cases {
            let mut l = route_lib();
            l.masters = lib().masters;
            l.masters[0].pins[0].antenna = good.clone();
            mutate(&mut l);
            let e = l.validate().unwrap_err();
            assert!(e.to_string().contains(want), "{want}: {e}");
            assert_eq!(decode(&raw_file(&l)).unwrap_err(), e, "{want}");
        }
    }
    #[test]
    fn wire_loads_round_trip_and_are_validated() {
        use crate::library::{WireLoad, WireLoadRange, WireLoadSelection, WireLoads};
        type Mutation = fn(&mut WireLoads);
        let model = WireLoad {
            name: "Small".into(),
            area: None,
            capacitance_ff: Some(0.0142),
            resistance: Some(0.0745),
            slope: Some(8.3631),
            // Not monotone in the length: only the fanouts must increase.
            fanout_length: vec![(1, 23.2746), (5, 86.2649), (6, 84.2649)],
        };
        let good = WireLoads {
            models: vec![model.clone()],
            default: Some("Small".into()),
            default_mode: Some("top".into()),
            resistance_unit_ohm: Some(1000.0),
            selections: vec![WireLoadSelection {
                name: "s".into(),
                ranges: vec![WireLoadRange {
                    min: 0.0,
                    max: 10.0,
                    model: "Small".into(),
                }],
            }],
        };
        let mut l = lib();
        l.wire_loads = good.clone();
        l.validate().unwrap();
        let bytes = encode(&l, [7; 32], &meta()).unwrap();
        assert_eq!(decode(&bytes).unwrap().0.wire_loads, good);
        let cases: [(&str, Mutation); 5] = [
            (
                "wire_loads.Small.fanout_length fanouts do not increase",
                |w| {
                    w.models[0].fanout_length = vec![(3, 1.0), (2, 2.0)];
                },
            ),
            (
                "wire_loads.Small.fanout_length fanouts do not increase",
                |w| {
                    w.models[0].fanout_length = vec![(3, 1.0), (3, 2.0)];
                },
            ),
            ("wire_loads.Small.slope is negative or not finite", |w| {
                w.models[0].slope = Some(-1.0);
            }),
            (
                "wire_loads.Small.fanout_length is negative or not finite",
                |w| {
                    w.models[0].fanout_length[0].1 = f64::NAN;
                },
            ),
            (
                "wire_load_selection s has an empty or non-finite area range",
                |w| {
                    w.selections[0].ranges[0].min = 11.0;
                },
            ),
        ];
        for (want, mutate) in cases {
            let mut w = good.clone();
            mutate(&mut w);
            let mut l = lib();
            l.wire_loads = w;
            let e = l.validate().unwrap_err();
            assert!(e.to_string().contains(want), "{want}: {e}");
        }
    }

    #[test]
    fn rcx_rules_round_trip_bit_for_bit_and_are_validated() {
        use craft_rcx_rules::{Context, Row, Rules, SectionCounts, Table};
        let row = |d: f64, c: f64| Row {
            dist_um: d,
            coupling: c,
            fringe: 0.012_345_678_9,
            res: 0.075,
        };
        let rules = |count: u8, metal: u8, c: f64| {
            Rules::from_tables(
                count,
                true,
                SectionCounts::default(),
                vec![Table {
                    metal,
                    context: Context::Over { below: 0 },
                    width_um: 0.14,
                    rows: vec![row(0.14, c), row(0.28, 0.5 * c)],
                }],
            )
        };
        let mut l = lib();
        let good = rules(1, 1, 0.1 + 0.2);
        l.rcx_rules = Some(std::sync::Arc::new(good.clone()));
        l.validate().unwrap();
        let bytes = encode(&l, [7; 32], &meta()).unwrap();
        let (back, _, _) = decode(&bytes).unwrap();
        assert_eq!(back, l);
        let got = back.rcx_rules().unwrap();
        assert_eq!(got, &good);
        // The index is built again: the lookup of the loaded copy is that of the original.
        assert_eq!(
            got.lookup(1, Context::Over { below: 0 }, 0.14, 0.2),
            good.lookup(1, Context::Over { below: 0 }, 0.14, 0.2)
        );
        for (want, bad) in [
            ("rcx_rules: 2 metals and 1 routing layers", rules(2, 1, 0.1)),
            (
                "rcx_rules: a table of a metal out of range",
                rules(1, 2, 0.1),
            ),
            ("rcx_rules.row", rules(1, 1, f64::NAN)),
        ] {
            let mut l = lib();
            l.rcx_rules = Some(std::sync::Arc::new(bad));
            let e = l.validate().unwrap_err();
            assert!(e.to_string().contains(want), "{want}: {e}");
        }
    }

    /// Breaks when a library without a model has a byte for it, or the model does not come back, is
    /// left out of the identity or is not checked against the layers.
    #[test]
    fn a_model_of_the_wires_is_behind_the_rest() {
        use crate::library::{RcChoices, RcModel};
        let mut l = lib();
        let name = l
            .layers
            .iter()
            .find(|x| x.kind == LayerKind::Routing)
            .unwrap()
            .name
            .clone();
        let content = craft_rckit::testing::content(&[&name], craft_rckit::testing::Second::Plates);
        let file = craft_rckit::testing::bytes(content);
        let of = |temp_c: f64, track_fill: f64, layers: &[&str]| {
            let choices = RcChoices {
                corner: "test".to_owned(),
                temp_c,
                track_fill,
                nominal_resistance: Vec::new(),
                layers: layers.iter().map(|n| Some((*n).to_owned())).collect(),
            };
            Some(std::sync::Arc::new(
                RcModel::new("m", file.clone(), choices).unwrap(),
            ))
        };
        let plain = l.body(Vec::new()).unwrap();
        assert_eq!(plain, postcard::to_stdvec(&l).unwrap());
        let digest = l.digest().unwrap();
        l.rc_model = of(25.0, 0.5, &[&name]);
        assert!(l.body(Vec::new()).unwrap().starts_with(&plain));
        assert_ne!(l.digest().unwrap(), digest);
        let bytes = encode(&l, [7; 32], &meta()).unwrap();
        assert_eq!(decode(&bytes).unwrap().0, l);
        for (want, bad) in [
            ("temperature", of(f64::INFINITY, 0.5, &[&name])),
            ("track fill", of(25.0, 1.5, &[&name])),
            ("not one layer name", of(25.0, 0.5, &[])),
            ("no layer other", of(25.0, 0.5, &["other"])),
        ] {
            l.rc_model = bad;
            let e = l.validate().unwrap_err().to_string();
            assert!(e.contains("rc_model") && e.contains(want), "{want}: {e}");
        }
        // Two sources of the same data.
        l.rc_model = of(25.0, 0.5, &[&name]);
        l.rcx_rules = Some(std::sync::Arc::new(craft_rcx_rules::Rules::from_tables(
            1,
            false,
            craft_rcx_rules::SectionCounts::default(),
            vec![],
        )));
        let e = l.validate().unwrap_err().to_string();
        assert!(e.contains("extraction tables too"), "{e}");
    }

    /// Breaks when the rare parts of a library do not come back, or wrong ones are accepted.
    #[test]
    fn the_rare_parts_round_trip_and_are_validated() {
        use crate::library::LibraryExtra;
        type Edit = fn(&mut LibraryExtra);
        let mut l = lib();
        let layer = l
            .layers
            .iter()
            .position(|x| x.kind == LayerKind::Routing)
            .unwrap();
        let width = l.layers[layer].width;
        let layer = craft_core::id::LayerId::new(u32::try_from(layer).unwrap());
        let shape = Shape {
            layer,
            rect: Rect {
                lo: Point { x: 0, y: 0 },
                hi: Point { x: 5, y: 5 },
            },
            mask: None,
        };
        l.masters[0].obstructions = vec![shape, shape];
        l.extra = LibraryExtra {
            wrong_way_widths: vec![(layer, width + 5)],
            router_only: vec![(craft_core::id::LibCellId::new(0), vec![1])],
        };
        let bytes = encode(&l, [7; 32], &meta()).unwrap();
        assert_eq!(decode(&bytes).unwrap().0, l);
        let bad: [(&str, Edit); 5] = [
            ("wrong_way", |e| e.wrong_way_widths[0].1 = 1),
            ("wrong_way", |e| {
                e.wrong_way_widths.push(e.wrong_way_widths[0]);
            }),
            ("router_only", |e| e.router_only[0].1 = vec![2]),
            ("router_only", |e| e.router_only[0].1 = vec![1, 0]),
            ("router_only", |e| {
                e.router_only[0].0 = craft_core::id::LibCellId::new(9999);
            }),
        ];
        for (want, edit) in bad {
            let mut l = l.clone();
            edit(&mut l.extra);
            let e = l.validate().unwrap_err().to_string();
            assert!(e.contains(want), "{want}: {e}");
        }
    }

    #[test]
    fn power_data_round_trips_and_is_validated() {
        type Edit = fn(&mut Library);
        let l = lib();
        let bytes = encode(&l, [7; 32], &meta()).unwrap();
        let (back, _, _) = decode(&bytes).unwrap();
        assert_eq!(back, l);
        assert_eq!(back.nom_voltage_v, Some(1.8));
        assert_eq!(back.masters[0].leakage_nw, Some(0.25));
        assert_eq!(back.masters[0].leakage_states.len(), 2);
        assert_eq!(back.masters[0].leakage_states[0].pg_pin, Some(1));
        assert_eq!(back.masters[0].pins[1].internal[0].pg_pin, Some(0));
        assert_eq!(back.masters[0].pins[1].internal.len(), 2);
        assert_eq!(
            back.masters[0].pins[1].internal[1].related,
            Vec::<u16>::new()
        );
        let cases: [(Edit, &str); 10] = [
            (|l| l.nom_voltage_v = Some(f64::NAN), "nom_voltage_v"),
            (
                |l| l.masters[0].leakage_nw = Some(f64::INFINITY),
                "leakage_nw",
            ),
            (
                |l| l.masters[0].leakage_states[0].value_nw = f64::NAN,
                "leakage_states[0].value",
            ),
            (
                |l| l.masters[0].leakage_states[0].pg_pin = Some(9),
                "leakage_states[0].pg_pin: pin index out of range",
            ),
            (
                |l| l.masters[0].pins[1].internal[0].pg_pin = Some(9),
                "internal[0].pg_pin: pin index out of range",
            ),
            (
                |l| {
                    l.masters[0].leakage_states[1].when = Function::TruthTable {
                        vars: vec![FnVar::Pin(9)],
                        bits: 0b10,
                    };
                },
                "leakage_states[1]",
            ),
            (
                |l| l.masters[0].pins[1].internal[0].related = vec![0, 7],
                "internal[0].related: pin index out of range",
            ),
            (
                |l| l.masters[0].pins[1].internal[0].related = vec![0, 0],
                "internal[0].related: pin 0 is listed twice",
            ),
            (
                |l| {
                    let a = &mut l.masters[0].pins[1].internal[1];
                    a.rise = None;
                },
                "neither a rise nor a fall",
            ),
            (
                |l| {
                    l.masters[0].pins[1].internal[0]
                        .fall
                        .as_mut()
                        .unwrap()
                        .values[0] = f64::NAN;
                },
                "internal[0].fall",
            ),
        ];
        for (edit, want) in cases {
            let mut l = lib();
            edit(&mut l);
            let e = l.validate().unwrap_err();
            assert!(e.to_string().contains(want), "{want}: {e}");
        }
    }

    /// A library whose first master has every kind of low-power data: three supply pins
    /// (ground 2, power 3, well 4), related pins, a power-down function, pin roles and ranges.
    fn low_power_lib() -> Library {
        use crate::library::{
            MasterLowPower, OperatingCondition, PgType, PinLowPower, PinRole, PinSupply,
            RelatedPins, RetentionCondition,
        };
        let mut l = lib();
        let supply = |pg_type, volts, related_bias| PinSupply {
            pg_type,
            voltage_name: Some("V".into()),
            volts: Some(volts),
            pg_function: Some(Function::TruthTable {
                vars: vec![FnVar::Pin(0)],
                bits: 0b01,
            }),
            switch_function: None,
            related_bias,
            std_cell_main_rail: true,
            direction: Some(PinDirection::Internal),
            permit_power_down: Some(false),
        };
        let m = &mut l.masters[0];
        for (n, s) in [
            ("Zg", supply(PgType::PrimaryGround, 0.0, None)),
            ("Zp", supply(PgType::PrimaryPower, 1.8, Some(4))),
            ("Zw", supply(PgType::Nwell, 1.8, None)),
        ] {
            let mut p = pin(n, PinDirection::Inout, None);
            p.supply = Some(s);
            m.pins.push(p);
        }
        m.pins[0].related = RelatedPins {
            power: Some(3),
            ground: Some(2),
            bias: Some(4),
        };
        m.pins[1].power_down = Some(Function::TruthTable {
            vars: vec![FnVar::Pin(2), FnVar::Pin(3)],
            bits: 0b0110,
        });
        m.pins[1].low_power = PinLowPower {
            role: Some(PinRole::Retention {
                class: "save".into(),
                disable_value: "0".into(),
            }),
            always_on: true,
            input_range_v: Some((1.2, 2.1)),
            output_range_v: Some((0.0, 1.0)),
            input_signal_level: Some("V".into()),
            isolation_enable_condition: Some(Function::TruthTable {
                vars: vec![FnVar::Pin(0)],
                bits: 0b10,
            }),
            save: Some("L".into()),
            restore: Some("H".into()),
            permit_power_down: Some(true),
            ..PinLowPower::default()
        };
        m.low_power = MasterLowPower {
            input_range_v: Some((1.0, 2.0)),
            retention_condition: Some(RetentionCondition {
                power_down_function: Some(Function::TruthTable {
                    vars: vec![FnVar::Pin(3)],
                    bits: 0b01,
                }),
                required_condition: None,
            }),
            power_cell_type: Some("standard".into()),
            is_decap: Some(false),
            ..MasterLowPower::default()
        };
        l.operating_conditions = vec![OperatingCondition {
            name: "tt".into(),
            process: Some(1.0),
            temperature_c: Some(25.0),
            voltage_v: Some(1.8),
            tree_type: Some("balanced_tree".into()),
            process_label: None,
            calc_mode: None,
        }];
        l.default_operating_conditions = Some("tt".into());
        l
    }

    fn sdf_lib() -> Library {
        let mut l = lib();
        let m = &mut l.masters[0];
        m.arcs[0].sdf = Some(SdfCond {
            cond: Some("B == 1'b1".into()),
            cond_start: Some("S == 1'b0".into()),
            cond_end: None,
            edges: Some(SdfEdges::EndEdge),
        });
        m.pins[0].pulse = PinPulse {
            min_pulse_width: vec![MinPulseWidth {
                high_ps: Some(200.0),
                low_ps: None,
                when: Some("SE".into()),
                sdf_cond: Some("SE == 1'b1".into()),
            }],
            minimum_period: vec![MinPeriod {
                period_ps: Some(800.0),
                when: None,
                sdf_cond: Some("SE == 1'b0".into()),
            }],
        };
        l
    }

    #[test]
    fn sclib_keeps_the_sdf_conditions() {
        let l = sdf_lib();
        let bytes = encode(&l, [7; 32], &meta()).unwrap();
        let (back, _, _) = decode(&bytes).unwrap();
        assert_eq!(back, l);
        let a = back.masters[0].arcs[0].sdf.as_ref().unwrap();
        assert_eq!(a.cond.as_deref(), Some("B == 1'b1"));
        assert_eq!(a.cond_start.as_deref(), Some("S == 1'b0"));
        assert_eq!(a.cond_end, None);
        assert_eq!(a.edges, Some(SdfEdges::EndEdge));
        let w = &back.masters[0].pins[0].pulse.min_pulse_width[0];
        assert_eq!((w.high_ps, w.low_ps), (Some(200.0), None));
        assert_eq!(w.sdf_cond.as_deref(), Some("SE == 1'b1"));
        assert_eq!(
            back.masters[0].pins[0].pulse.minimum_period[0].period_ps,
            Some(800.0)
        );
        // Each field is part of the identity.
        let base = l.digest().unwrap();
        assert_ne!(base, lib().digest().unwrap());
        for edit in [
            (|l: &mut Library| l.masters[0].arcs[0].sdf.as_mut().unwrap().cond = None)
                as fn(&mut Library),
            |l| l.masters[0].arcs[0].sdf.as_mut().unwrap().cond_end = Some("x".into()),
            |l| l.masters[0].arcs[0].sdf.as_mut().unwrap().edges = Some(SdfEdges::NoEdge),
            |l| l.masters[0].pins[0].pulse.min_pulse_width[0].sdf_cond = None,
            |l| l.masters[0].pins[0].pulse.minimum_period[0].sdf_cond = Some("y".into()),
        ] {
            let mut e = sdf_lib();
            edit(&mut e);
            assert_ne!(e.digest().unwrap(), base);
        }
        // A pulse width that is negative is refused.
        let mut bad = sdf_lib();
        bad.masters[0].pins[0].pulse.min_pulse_width[0].high_ps = Some(-1.0);
        assert!(
            encode(&bad, [7; 32], &meta())
                .unwrap_err()
                .to_string()
                .contains("pulse.min_pulse_width[0].high_ps is negative")
        );
    }

    #[test]
    fn sclib_round_trips_the_low_power_data() {
        type Edit = fn(&mut Library);
        let l = low_power_lib();
        let bytes = encode(&l, [7; 32], &meta()).unwrap();
        let (back, _, _) = decode(&bytes).unwrap();
        assert_eq!(back, l);
        assert_eq!(
            back.masters[0].pins[3]
                .supply
                .as_ref()
                .unwrap()
                .related_bias,
            Some(4)
        );
        assert_eq!(back.masters[0].pins[0].related.power, Some(3));
        assert_eq!(back.default_operating_conditions.as_deref(), Some("tt"));
        // The data is part of the identity.
        assert_ne!(l.digest().unwrap(), lib().digest().unwrap());
        let cases: [(Edit, &str); 11] = [
            (
                |l| l.masters[0].pins[0].related.power = Some(9),
                "related.power: pin index out of range",
            ),
            (
                |l| l.masters[0].pins[0].related.power = Some(2),
                "related.power: pin 2 is not a supply pin of the right type",
            ),
            (
                |l| l.masters[0].pins[0].related.ground = Some(3),
                "related.ground: pin 3 is not a supply pin",
            ),
            (
                |l| l.masters[0].pins[0].related.bias = Some(1),
                "related.bias: pin 1 is not a supply pin",
            ),
            (
                |l| l.masters[0].pins[3].supply.as_mut().unwrap().related_bias = Some(2),
                "supply.related_bias: pin 2",
            ),
            (
                |l| l.masters[0].pins[3].supply.as_mut().unwrap().volts = Some(f64::NAN),
                "supply.volts",
            ),
            (
                |l| {
                    l.masters[0].pins[1].power_down = Some(Function::TruthTable {
                        vars: vec![FnVar::Pin(9)],
                        bits: 0,
                    });
                },
                "power_down",
            ),
            (
                |l| l.masters[0].pins[1].low_power.input_range_v = Some((f64::NAN, 1.0)),
                "low_power.input_range_v",
            ),
            (
                |l| l.masters[0].low_power.output_range_v = Some((0.0, f64::INFINITY)),
                "output_range_v",
            ),
            (
                |l| l.operating_conditions[0].voltage_v = Some(f64::NAN),
                "operating_conditions tt.voltage_v",
            ),
            (
                |l| {
                    let o = l.operating_conditions[0].clone();
                    l.operating_conditions.push(o);
                },
                "a name is listed twice",
            ),
        ];
        for (edit, want) in cases {
            let mut l = low_power_lib();
            edit(&mut l);
            let e = l.validate().unwrap_err();
            assert!(e.to_string().contains(want), "{want}: {e}");
        }
    }

    /// The hashes changed with the supply pin (`pg_pin`) of the leakage states and of the
    /// internal power groups, and with `LeakageState` as a record of its own, and with the SDF
    /// conditions of the arcs and the pulse and period groups of the pins, and with the driver
    /// waveforms of the arcs, with the mask data, with the ports of pins that must be joined and
    /// with `VIAINPINONLY` of a pin.
    /// The format version stays 1 before the first
    /// release candidate.
    #[test]
    fn golden_bytes() {
        let bytes = encode(&lib(), [7; 32], &meta()).unwrap();
        let body = &bytes[bytes.len() - body_len(&bytes)..];
        assert_eq!(
            blake3::hash(body).to_hex().as_str(),
            "43c9f4f2137ff4e050b8133725f7b2848ae686081ebef289301ac5b74cecdb1a"
        );
        assert_eq!(
            blake3::hash(&bytes).to_hex().as_str(),
            "401d1094a036a9a52e6dab5d2e0a8c0fd9c5d3d90272c81ebd0e4f986fc27b2d"
        );
    }

    #[test]
    fn write_file_replaces_stale_tmp() {
        let dir = std::env::temp_dir().join(format!("sclib-write-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("x.sclib");
        let tmp = dir.join("x.sclib.tmp");
        fs::write(&tmp, b"stale").unwrap();
        let mut perms = fs::metadata(&tmp).unwrap().permissions();
        perms.set_readonly(true);
        fs::set_permissions(&tmp, perms).unwrap();
        write_file(&path, b"fresh").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"fresh");
        assert!(fs::metadata(&path).unwrap().permissions().readonly());
        assert!(!tmp.exists());
        // Writing again over the read-only file works.
        write_file(&path, b"again").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"again");
        let mut perms = fs::metadata(&path).unwrap().permissions();
        #[allow(clippy::permissions_set_readonly_false)]
        perms.set_readonly(false);
        fs::set_permissions(&path, perms).unwrap();
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn input_hash_sensitivity() {
        let h =
            |role, bytes: &'static [u8], knobs: &[u8], v| input_hash(&[(role, bytes)], knobs, v);
        let base = h(InputRole::Liberty, b"abc", b"k", "v1");
        assert_eq!(base, h(InputRole::Liberty, b"abc", b"k", "v1"));
        assert_ne!(base, h(InputRole::Liberty, b"abd", b"k", "v1"));
        assert_ne!(base, h(InputRole::TechLef, b"abc", b"k", "v1"));
        assert_ne!(base, h(InputRole::Liberty, b"abc", b"l", "v1"));
        assert_ne!(base, h(InputRole::Liberty, b"abc", b"k", "v2"));
    }

    #[test]
    fn schema_has_docs() {
        let s = serde_json::to_value(schemars::schema_for!(Library)).unwrap();
        let props = s["$defs"]["Master"]["properties"].as_object().unwrap();
        assert!(props.len() >= 14);
        for (name, p) in props {
            let d = p["description"].as_str().unwrap_or("");
            assert!(!d.is_empty(), "Master.{name} has no description");
        }
    }
}
