//! Diagnostics: typed events with a stable code, severity and locations.

use std::borrow::Cow;

use craft_core::geom::Point;
use craft_core::id::{
    BlockageId, BusId, DpRegionId, Epoch, GcellGridId, GroupId, InstId, IoPinId, LibCellId,
    ModuleId, NetId, PinId, PortId, RegionId, RowId, SegId, TrackId, ViaDefId, ViaId,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// How serious a diagnostic is.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    /// The step cannot continue correctly.
    Error,
    /// Suspicious, but the step can continue.
    Warning,
    /// Information only.
    Note,
}

/// A stable diagnostic code such as `DB0001`, with the severity it is raised with.
///
/// A code made by [`Code::error`], [`Code::warning`] or [`Code::note`] carries its severity,
/// and [`Diagnostic::new`] takes the severity of a diagnostic from it, so no call site can
/// raise a code with another severity. A code read from JSON has no severity: it names a
/// code but cannot raise a diagnostic. Equality compares the text only.
#[derive(Debug, Clone)]
pub struct Code {
    text: Cow<'static, str>,
    severity: Option<Severity>,
}

impl PartialEq for Code {
    fn eq(&self, other: &Self) -> bool {
        self.text == other.text
    }
}

impl Eq for Code {}

impl PartialEq<Code> for &Code {
    fn eq(&self, other: &Code) -> bool {
        **self == *other
    }
}

impl Serialize for Code {
    fn serialize<S: serde::Serializer>(&self, ser: S) -> Result<S::Ok, S::Error> {
        ser.serialize_str(&self.text)
    }
}

impl<'de> Deserialize<'de> for Code {
    fn deserialize<D: serde::Deserializer<'de>>(de: D) -> Result<Self, D::Error> {
        Ok(Self {
            text: Cow::Owned(String::deserialize(de)?),
            severity: None,
        })
    }
}

impl JsonSchema for Code {
    fn schema_name() -> Cow<'static, str> {
        Cow::Borrowed("Code")
    }

    fn json_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
        schemars::json_schema!({ "type": "string" })
    }
}

impl Code {
    /// An error code. Use [`Code::is_valid`] to check its form.
    #[must_use]
    pub const fn error(s: &'static str) -> Self {
        Self::with(s, Severity::Error)
    }

    /// A warning code.
    #[must_use]
    pub const fn warning(s: &'static str) -> Self {
        Self::with(s, Severity::Warning)
    }

    /// A note code.
    #[must_use]
    pub const fn note(s: &'static str) -> Self {
        Self::with(s, Severity::Note)
    }

    const fn with(s: &'static str, severity: Severity) -> Self {
        Self {
            text: Cow::Borrowed(s),
            severity: Some(severity),
        }
    }

    /// The code text.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.text
    }

    /// The severity the code is raised with, or `None` for a code read from JSON.
    #[must_use]
    pub const fn severity(&self) -> Option<Severity> {
        self.severity
    }

    /// True for two to four upper-case ASCII letters followed by four digits.
    #[must_use]
    pub fn is_valid(&self) -> bool {
        let b = self.text.as_bytes();
        let Some(letters) = b.len().checked_sub(4) else {
            return false;
        };
        (2..=4).contains(&letters)
            && b[..letters].iter().all(u8::is_ascii_uppercase)
            && b[letters..].iter().all(u8::is_ascii_digit)
    }
}

/// The description of a registered diagnostic code.
#[derive(Serialize, Debug, Clone)]
pub struct CodeInfo {
    /// The code.
    pub code: Code,
    /// One-line summary.
    pub summary: &'static str,
    /// Longer explanation, with how to fix it.
    pub explanation: &'static str,
}

impl CodeInfo {
    /// The severity the code is raised with. The last sentence of the explanation states the
    /// same severity; `cargo xtask` checks that the two agree.
    ///
    /// # Panics
    ///
    /// Panics if the code has no severity, which a registered code always has.
    #[must_use]
    pub fn severity(&self) -> Severity {
        self.code
            .severity()
            .unwrap_or_else(|| panic!("{} has no severity", self.code.as_str()))
    }
}

/// The JSON parameters of a command do not match its schema.
pub const API0001: Code = Code::error("API0001");
/// The output of a command could not be serialised.
pub const API0002: Code = Code::error("API0002");
/// A resolved knob value is missing or has the wrong type.
pub const API0003: Code = Code::error("API0003");
/// A knob value has the wrong type, is out of range or is not an allowed choice.
pub const API0004: Code = Code::error("API0004");
/// A metric value is not finite.
pub const API0005: Code = Code::warning("API0005");

/// The codes of this crate.
pub const CODES: &[CodeInfo] = &[
    CodeInfo {
        code: API0001,
        summary: "parameters do not match the schema",
        explanation: "The JSON parameters of a command could not be read into its parameter type. \
                      Check them against the command's parameter schema. Severity: error.",
    },
    CodeInfo {
        code: API0002,
        summary: "output could not be serialised",
        explanation: "The output of a command could not be turned into JSON. This is a bug in the \
                      command. Severity: error.",
    },
    CodeInfo {
        code: API0003,
        summary: "a resolved knob value is missing or has the wrong type",
        explanation: "A typed knob set was read from resolved values, and a value was missing or \
                      had the wrong type. Knob resolution should have caught this, so it is a bug \
                      in the knob schema or the resolver. Severity: error.",
    },
    CodeInfo {
        code: API0004,
        summary: "a knob value has the wrong type, is out of range or is not an allowed choice",
        explanation: "A value set for a knob does not fit the knob's type. The message names the \
                      knob and the allowed type, range or choices. Change the value in the flow \
                      file, config or command line. Severity: error.",
    },
    CodeInfo {
        code: API0005,
        summary: "metric value not finite",
        explanation: "A step tried to record a metric whose value is NaN or infinite. The value \
                      was not recorded. The payload names the metric. The step is the step of the \
                      event. Severity: warning.",
    },
];

/// A reference to a database object.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ObjRef {
    /// A module.
    Module(ModuleId),
    /// An instance.
    Inst(InstId),
    /// A net.
    Net(NetId),
    /// A pin.
    Pin(PinId),
    /// A port of a module.
    Port(PortId),
    /// A declared bus of a module.
    Bus(BusId),
    /// A placement row.
    Row(RowId),
    /// A routing track pattern.
    Track(TrackId),
    /// An I/O pin.
    IoPin(IoPinId),
    /// A placement or routing blockage.
    Blockage(BlockageId),
    /// A region.
    Region(RegionId),
    /// A group of instances.
    Group(GroupId),
    /// A route segment.
    Seg(SegId),
    /// A cell of the loaded library set.
    LibCell(LibCellId),
    /// A datapath region.
    DpRegion(DpRegionId),
    /// A via instance of the routing.
    Via(ViaId),
    /// A via definition of the design.
    ViaDef(ViaDefId),
    /// A gcell grid pattern.
    GcellGrid(GcellGridId),
}

impl std::fmt::Display for ObjRef {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Module(id) => id.fmt(f),
            Self::Inst(id) => id.fmt(f),
            Self::Net(id) => id.fmt(f),
            Self::Pin(id) => id.fmt(f),
            Self::Port(id) => id.fmt(f),
            Self::Bus(id) => id.fmt(f),
            Self::Row(id) => id.fmt(f),
            Self::Track(id) => id.fmt(f),
            Self::IoPin(id) => id.fmt(f),
            Self::Blockage(id) => id.fmt(f),
            Self::Region(id) => id.fmt(f),
            Self::Group(id) => id.fmt(f),
            Self::Seg(id) => id.fmt(f),
            Self::LibCell(id) => id.fmt(f),
            Self::DpRegion(id) => id.fmt(f),
            Self::Via(id) => id.fmt(f),
            Self::ViaDef(id) => id.fmt(f),
            Self::GcellGrid(id) => id.fmt(f),
        }
    }
}

/// Where a diagnostic applies.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Location {
    /// A database object, optionally at a die position.
    Object {
        /// The object.
        obj: ObjRef,
        /// The position, if any.
        at: Option<Point>,
    },
    /// A byte range in a source file.
    Span {
        /// The file path.
        file: String,
        /// Start offset in bytes (inclusive).
        start: u64,
        /// End offset in bytes (exclusive).
        end: u64,
    },
}

/// An offset of a [`Location::Span`] as an index into the text in memory. An offset beyond the
/// address range gives `usize::MAX`, which is past the end of every text.
#[must_use]
pub fn text_index(at: u64) -> usize {
    usize::try_from(at).unwrap_or(usize::MAX)
}

/// A machine-applicable suggestion: a command with parameters.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq)]
pub struct FixIt {
    /// The command name.
    pub command: String,
    /// The command parameters.
    #[serde(serialize_with = "serialize_sorted")]
    pub params: serde_json::Value,
}

/// Serialises a JSON value with object keys in sorted order, whatever order the map keeps.
fn serialize_sorted<S: serde::Serializer>(
    value: &serde_json::Value,
    ser: S,
) -> Result<S::Ok, S::Error> {
    crate::json::sorted(value).serialize(ser)
}

/// A typed event with a stable code, severity, step path, epoch, locations and payload.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq)]
pub struct Diagnostic {
    /// The stable code.
    code: Code,
    /// The severity. It is the severity of the code, unless the severity policy changed it
    /// (see [`Diagnostic::with_severity`]).
    severity: Severity,
    /// The human-readable message.
    pub message: String,
    /// The step path that raised it, if known.
    pub step: Option<String>,
    /// The epoch it refers to, if any.
    pub epoch: Option<Epoch>,
    /// Where it applies.
    pub locations: Vec<Location>,
    /// Extra structured data.
    #[serde(serialize_with = "serialize_sorted")]
    pub payload: serde_json::Value,
    /// Suggested fixes.
    pub fixits: Vec<FixIt>,
}

impl Diagnostic {
    /// A new diagnostic of `code`, with the severity of the code.
    ///
    /// # Panics
    ///
    /// Panics if `code` has no severity, as a code read from JSON has none. Every code
    /// constant has one.
    #[must_use]
    pub fn new(code: Code, message: impl Into<String>) -> Self {
        let Some(severity) = code.severity() else {
            panic!("{} has no severity, so it cannot be raised", code.as_str());
        };
        Self {
            code,
            severity,
            message: message.into(),
            step: None,
            epoch: None,
            locations: Vec::new(),
            payload: serde_json::Value::Null,
            fixits: Vec::new(),
        }
    }

    /// The stable code.
    #[must_use]
    pub fn code(&self) -> &Code {
        &self.code
    }

    /// The severity.
    #[must_use]
    pub fn severity(&self) -> Severity {
        self.severity
    }

    /// The same diagnostic with another severity. Only the severity policy changes the
    /// severity of a raised diagnostic; the code keeps its own.
    #[must_use]
    pub fn with_severity(mut self, severity: Severity) -> Self {
        self.severity = severity;
        self
    }

    /// Sets the step path.
    #[must_use]
    pub fn with_step(mut self, step: Option<String>) -> Self {
        self.step = step;
        self
    }

    /// Sets the epoch.
    #[must_use]
    pub fn with_epoch(mut self, epoch: Option<Epoch>) -> Self {
        self.epoch = epoch;
        self
    }

    /// Sets the message.
    #[must_use]
    pub fn with_message(mut self, message: String) -> Self {
        self.message = message;
        self
    }

    /// Adds a location.
    #[must_use]
    pub fn at(mut self, location: Location) -> Self {
        self.locations.push(location);
        self
    }

    /// Sets the payload.
    #[must_use]
    pub fn with_payload(mut self, payload: serde_json::Value) -> Self {
        self.payload = payload;
        self
    }

    /// Keeps `related` in the payload, under the key `related`: the other diagnostics of the
    /// failure this one stands for. [`Diagnostic::take_related`] gives them back.
    #[must_use]
    pub fn with_related(mut self, related: &[Diagnostic]) -> Self {
        let list = serde_json::to_value(related).unwrap_or(serde_json::Value::Null);
        match &mut self.payload {
            serde_json::Value::Object(o) => {
                o.insert("related".to_owned(), list);
            }
            other => *other = serde_json::json!({ "related": list }),
        }
        self
    }

    /// Removes and returns the diagnostics that [`Diagnostic::with_related`] kept.
    pub fn take_related(&mut self) -> Vec<Diagnostic> {
        let list = match &mut self.payload {
            serde_json::Value::Object(o) => o.remove("related"),
            _ => None,
        };
        list.and_then(|v| serde_json::from_value(v).ok())
            .unwrap_or_default()
    }

    /// Adds a fix-it.
    #[must_use]
    pub fn with_fixit(mut self, fixit: FixIt) -> Self {
        self.fixits.push(fixit);
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use craft_core::geom::Point;
    use craft_core::id::{InstId, NetId};

    #[test]
    fn enums_serialise_in_snake_case() {
        assert_eq!(
            serde_json::to_string(&Severity::Warning).unwrap(),
            "\"warning\""
        );
        let obj = serde_json::to_string(&ObjRef::Inst(InstId::new(3))).unwrap();
        assert!(obj.starts_with("{\"inst\":"), "{obj}");
        let span = Location::Span {
            file: "a".into(),
            start: 0,
            end: 1,
        };
        assert!(
            serde_json::to_string(&span)
                .unwrap()
                .starts_with("{\"span\":")
        );
    }

    #[test]
    fn obj_ref_dp_region_round_trips() {
        use craft_core::id::DpRegionId;
        let r = ObjRef::DpRegion(DpRegionId::new(2));
        let v = serde_json::to_value(r).unwrap();
        assert_eq!(v, serde_json::json!({"dp_region": 2}));
        assert_eq!(serde_json::from_value::<ObjRef>(v).unwrap(), r);
        assert_eq!(r.to_string(), "dp_region#2");
    }

    #[test]
    fn diagnostic_json_roundtrip() {
        let d = Diagnostic::new(Code::error("DB0001"), "bad net")
            .at(Location::Object {
                obj: ObjRef::Inst(InstId::new(3)),
                at: Some(Point { x: 1, y: 2 }),
            })
            .with_fixit(FixIt {
                command: "db.delete".into(),
                params: serde_json::json!({"id": 3}),
            });
        let json = serde_json::to_string(&d).unwrap();
        let back: Diagnostic = serde_json::from_str(&json).unwrap();
        assert_eq!(d, back);
    }

    #[test]
    fn epoch_roundtrip_and_obj_display() {
        let mut d = Diagnostic::new(Code::error("DB0001"), "x");
        d.epoch = Some(Epoch(7));
        let back: Diagnostic = serde_json::from_str(&serde_json::to_string(&d).unwrap()).unwrap();
        assert_eq!(back.epoch, Some(Epoch(7)));
        assert_eq!(ObjRef::Inst(InstId::new(1)).to_string(), "inst#1");
        assert_eq!(ObjRef::Net(NetId::new(2)).to_string(), "net#2");
    }

    #[test]
    fn api_codes_are_valid() {
        let mut seen = std::collections::BTreeSet::new();
        for c in CODES {
            assert!(c.code.is_valid(), "{}", c.code.as_str());
            assert!(seen.insert(c.code.as_str().to_owned()), "duplicate");
            assert!(!c.summary.is_empty() && !c.explanation.is_empty());
        }
        assert_eq!(CODES.len(), 5);
    }

    #[test]
    fn a_code_read_from_json_has_no_severity() {
        let code: Code = serde_json::from_str("\"DB0001\"").unwrap();
        assert_eq!(code.severity(), None);
        assert_eq!(code, Code::error("DB0001"));
        assert_eq!(Code::warning("DB0001").severity(), Some(Severity::Warning));
    }

    #[test]
    #[should_panic(expected = "DB0001 has no severity")]
    fn a_diagnostic_cannot_be_raised_with_a_code_from_json() {
        let code: Code = serde_json::from_str("\"DB0001\"").unwrap();
        let _ = Diagnostic::new(code, "x");
    }

    #[test]
    fn diagnostic_wire_form_has_code_and_severity() {
        let d = Diagnostic::new(Code::warning("DB0001"), "m");
        let v = serde_json::to_value(&d).unwrap();
        assert_eq!(v["code"], "DB0001");
        assert_eq!(v["severity"], "warning");
        assert_eq!(v["message"], "m");
        let back: Diagnostic = serde_json::from_value(v).unwrap();
        assert_eq!(back, d);
        assert_eq!(back.code().severity(), None);
        assert_eq!(back.severity(), Severity::Warning);
    }

    #[test]
    fn code_validity() {
        assert!(Code::error("DB0001").is_valid());
        assert!(!Code::error("db1").is_valid());
    }

    #[test]
    fn fixit_params_keys_sorted() {
        let mut m = serde_json::Map::new();
        m.insert("b".into(), 1.into());
        m.insert("a".into(), 2.into());
        let f = FixIt {
            command: "c".into(),
            params: serde_json::Value::Object(m),
        };
        let s = serde_json::to_string(&f).unwrap();
        assert_eq!(s, r#"{"command":"c","params":{"a":2,"b":1}}"#);
    }

    #[test]
    fn schema_exports() {
        let s = serde_json::to_value(schemars::schema_for!(Diagnostic)).unwrap();
        assert_eq!(s["title"], "Diagnostic");
    }
}
