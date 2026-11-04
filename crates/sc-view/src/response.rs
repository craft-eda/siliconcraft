//! Response envelopes for canonical query families.

pub use crate::observation::RawObservationPage;
use crate::{
    LeaseId, ObjectId, SessionId, ViewKey,
    limits::Limits,
    request::{Cursor, Version},
};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QueryResult<T> {
    pub key: ViewKey,
    pub data: T,
    pub truncated: bool,
    pub next: Option<Cursor>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "availability", rename_all = "snake_case", deny_unknown_fields)]
pub enum Availability<T> {
    Available { data: T },
    Unavailable { reason: String },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HelloResponse {
    pub version: Version,
    pub limits: Limits,
    pub timing: crate::timing::TimingCapability,
    pub status: SessionStatus,
}

macro_rules! fixed_enum {
    ($name:ident { $($variant:ident),+ $(,)? }) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
        #[serde(rename_all = "snake_case")]
        pub enum $name { $($variant),+ }
    };
}
fixed_enum!(SessionMode {
    CheckpointReadOnly,
    Live
});
fixed_enum!(SessionActivity { Idle, Busy });
fixed_enum!(Readiness {
    Ready,
    RecoveryBaselinePending,
    InvalidCurrent,
    Unavailable,
    Ended
});
fixed_enum!(PublicationStatus {
    Detached,
    Queued,
    HandoffFull,
    ResourceExhausted,
    BaselineTooLarge,
    AccountingUnavailable,
    MetadataRefused,
    Closed,
    Ineligible,
    Ended
});
fixed_enum!(CommandOutcome { Accepted, Rejected });
fixed_enum!(CommandRecovery {
    NotNeeded,
    Restored,
    Failed
});
fixed_enum!(ReportUnavailable {
    ResourceExhausted,
    EncodingFailed
});
fixed_enum!(CancelCommandState {
    Requested,
    NotFound,
    NotCancellable,
    AlreadyCompleted
});

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "independent explicit wire capability flags"
)]
pub struct Capabilities {
    pub observations: bool,
    pub registry_discovery: bool,
    pub registry_query: bool,
    pub registry_mutation: bool,
    pub cancel_command: bool,
    pub undo: bool,
    pub redo: bool,
    pub history: bool,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SessionStatus {
    pub session: SessionId,
    pub key: Option<ViewKey>,
    pub command_state: Option<crate::CommandStateKey>,
    pub mode: SessionMode,
    pub activity: SessionActivity,
    pub readiness: Readiness,
    pub publication: PublicationStatus,
    pub capabilities: Capabilities,
}
impl SessionStatus {
    /// Explicit no-writer status for a query-only transport.
    #[must_use]
    pub const fn query_only(session: SessionId, key: Option<ViewKey>) -> Self {
        Self {
            session,
            key,
            command_state: None,
            mode: SessionMode::CheckpointReadOnly,
            activity: SessionActivity::Idle,
            readiness: Readiness::Unavailable,
            publication: PublicationStatus::Detached,
            capabilities: Capabilities {
                observations: false,
                registry_discovery: false,
                registry_query: false,
                registry_mutation: false,
                cancel_command: false,
                undo: false,
                redo: false,
                history: false,
            },
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CancelCommandResponse {
    pub state: CancelCommandState,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CommandReport {
    pub output: serde_json::Value,
    pub diagnostics: Vec<sc_api::diag::Diagnostic>,
    pub metrics: Vec<sc_api::event::Metric>,
}
#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "availability", rename_all = "snake_case", deny_unknown_fields)]
pub enum CommandReportAvailability {
    Available { data: CommandReport },
    Unavailable { reason: ReportUnavailable },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Lease {
    pub lease: LeaseId,
    pub key: ViewKey,
    pub idle_ms: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ObjectSummary {
    pub object: ObjectId,
    pub name: String,
}

/// One transaction in the exact leased publication's current-step journal.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HistoryEntry {
    pub label: String,
    pub epoch: u64,
    pub applied: bool,
}

/// Why a table object cannot be assigned one path from the top.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PathUnavailable {
    NoTop,
    Unreachable,
    SharedOrCyclic,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "availability", rename_all = "snake_case", deny_unknown_fields)]
pub enum ObjectPath {
    Available { path: String },
    Unavailable { reason: PathUnavailable },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GeometryUnavailable {
    Unplaced,
    MissingMaster,
    AggregateUnavailable,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "availability", rename_all = "snake_case", deny_unknown_fields)]
pub enum ObjectGeometry {
    Available { bounds: [i32; 4] },
    Unavailable { reason: GeometryUnavailable },
}

/// A real selectable table row. Display paths never replace raw identity.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SelectionObject {
    pub object: ObjectId,
    pub name: String,
    pub bit: Option<i32>,
    pub path: ObjectPath,
    pub geometry: ObjectGeometry,
}

/// Canonical joined identity, or why only raw connectivity is available.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "availability", rename_all = "snake_case", deny_unknown_fields)]
pub enum JoinedNet {
    Available { net: ObjectId },
    Unavailable { reason: PathUnavailable },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EndpointUnavailable {
    Unplaced,
    MissingMaster,
    MissingShapes,
    NoPhysicalIo,
    ModuleBoundary,
}

/// A real source shape and its lower-left anchor. Physical I/O keeps its own identity.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "availability", rename_all = "snake_case", deny_unknown_fields)]
pub enum EndpointGeometry {
    Available {
        source: ObjectId,
        bounds: [i32; 4],
        anchor: [i32; 2],
        technology_layer: Option<u32>,
    },
    Unavailable {
        reason: EndpointUnavailable,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NetEndpoint {
    pub object: ObjectId,
    pub owner: ObjectId,
    pub name: String,
    pub bit: Option<i32>,
    /// The endpoint's original raw net, before boundary joining.
    pub net: ObjectId,
    pub geometry: EndpointGeometry,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConnectionKind {
    LogicalConnection,
}

/// A visual relationship between real endpoint anchors, not routed geometry.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LogicalConnection {
    pub kind: ConnectionKind,
    pub from: ObjectId,
    pub to: ObjectId,
    pub coordinates: [i32; 4],
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NetPage {
    pub net: ObjectId,
    pub joined: JoinedNet,
    pub total_endpoints: u64,
    /// All endpoints outside this page, including earlier pages.
    pub omitted_endpoints: u64,
    /// Endpoints on this page without a real anchor.
    pub unavailable_geometry: u64,
    /// Page-local star segments excluded by the configured record limit.
    pub omitted_connections: u64,
    pub endpoints: Vec<NetEndpoint>,
    pub connections: Vec<LogicalConnection>,
}

/// A master reference in the namespace of its owning design or library set.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum PropertyMaster {
    Module { raw: u32, name: String },
    LibraryCell { raw: u32, name: String },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PropertyStatus {
    Unplaced,
    Placed,
    Fixed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PropertyOrientation {
    N,
    S,
    E,
    W,
    Fn,
    Fs,
    Fe,
    Fw,
}

/// A single instance property, in deterministic page order.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "property",
    content = "value",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum Property {
    Name(String),
    Master(PropertyMaster),
    Location { x: i32, y: i32 },
    Orientation(PropertyOrientation),
    Status(PropertyStatus),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PropertyPage {
    pub object: ObjectId,
    pub geometry: ObjectGeometry,
    pub properties: Vec<Property>,
}

/// Successful writes expose only their accepted complete view identity.
#[derive(Debug, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CommandResponse {
    pub key: Option<ViewKey>,
    pub command_state: Option<crate::CommandStateKey>,
    pub outcome: CommandOutcome,
    pub recovery: CommandRecovery,
    pub readiness: Readiness,
    pub publication: PublicationStatus,
    pub report: CommandReportAvailability,
}

/// Complete encoded response backing. Decoding the report allocates caller-owned trees.
#[derive(Debug)]
pub struct RawCommandResponse {
    pub key: Option<ViewKey>,
    pub command_state: Option<crate::CommandStateKey>,
    pub outcome: CommandOutcome,
    pub recovery: CommandRecovery,
    pub readiness: Readiness,
    pub publication: PublicationStatus,
    bytes: Vec<u8>,
    report: std::ops::Range<usize>,
    // Empty only for an unavailable report; an encoded array is never empty.
    metrics: std::ops::Range<usize>,
}
impl RawCommandResponse {
    /// The complete tagged report, with no hidden materialized output tree.
    #[must_use]
    pub fn raw_report(&self) -> &str {
        std::str::from_utf8(&self.bytes[self.report.clone()]).unwrap_or("")
    }
    /// Validated metric array borrowed from the retained frame. `None` means
    /// unavailable; `Some("[]")` is a complete result with no metrics.
    #[must_use]
    pub fn raw_metrics(&self) -> Option<&str> {
        (!self.metrics.is_empty())
            .then(|| std::str::from_utf8(&self.bytes[self.metrics.clone()]).unwrap_or(""))
    }
    /// Materializes complete diagnostics, output and metrics in caller-owned allocations.
    /// # Errors
    /// Returns an error when the report does not match its typed schema.
    pub fn decode_report(&self) -> Result<CommandReportAvailability, serde_json::Error> {
        serde_json::from_str(self.raw_report())
    }
    #[cfg(unix)]
    pub(crate) fn from_frame(
        bytes: Vec<u8>,
        range: std::ops::Range<usize>,
        session: Option<SessionId>,
    ) -> Result<Self, crate::error::ViewError> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Envelope<'a> {
            key: Option<ViewKey>,
            #[serde(deserialize_with = "required_command_state")]
            command_state: Option<crate::CommandStateKey>,
            outcome: CommandOutcome,
            recovery: CommandRecovery,
            readiness: Readiness,
            publication: PublicationStatus,
            #[serde(borrow)]
            report: &'a serde_json::value::RawValue,
        }
        #[derive(Deserialize, PartialEq)]
        #[serde(rename_all = "snake_case")]
        enum AvailabilityTag {
            Available,
            Unavailable,
        }
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Report<'a> {
            availability: AvailabilityTag,
            #[serde(borrow, default, deserialize_with = "present")]
            data: Option<&'a serde_json::value::RawValue>,
            #[serde(default, deserialize_with = "present")]
            reason: Option<ReportUnavailable>,
        }
        let envelope: Envelope<'_> = serde_json::from_slice(&bytes[range])
            .map_err(|_| crate::invalid("invalid command response envelope"))?;
        if validate_command_authority(envelope.key, envelope.command_state, envelope.readiness)
            .is_err()
        {
            return Err(crate::invalid("inconsistent command state authority"));
        }
        if envelope
            .key
            .is_some_and(|key| session != Some(key.session) || key.revision != 0)
            || (envelope.outcome == CommandOutcome::Accepted
                && envelope.recovery != CommandRecovery::NotNeeded)
            || (matches!(
                envelope.readiness,
                Readiness::InvalidCurrent | Readiness::Ended
            ) && envelope.key.is_some())
            || (matches!(
                envelope.readiness,
                Readiness::Ready | Readiness::RecoveryBaselinePending
            ) && envelope.key.is_none())
            || (envelope.recovery == CommandRecovery::Failed
                && envelope.readiness != Readiness::InvalidCurrent)
        {
            return Err(crate::invalid(
                "inconsistent command outcome, recovery, readiness or session",
            ));
        }
        let report = serde_json::from_str::<Report<'_>>(envelope.report.get())
            .map_err(|_| crate::invalid("invalid command report envelope"))?;
        let metrics = match (report.availability, report.data, report.reason) {
            (AvailabilityTag::Available, Some(data), None) => {
                #[derive(Deserialize)]
                #[serde(deny_unknown_fields)]
                struct Data<'a> {
                    #[serde(borrow)]
                    output: &'a serde_json::value::RawValue,
                    #[serde(borrow)]
                    diagnostics: &'a serde_json::value::RawValue,
                    #[serde(borrow)]
                    metrics: &'a serde_json::value::RawValue,
                }
                let data: Data<'_> = serde_json::from_str(data.get())
                    .map_err(|_| crate::invalid("invalid command report fields"))?;
                let _ = data.output;
                if !data.diagnostics.get().starts_with('[') {
                    return Err(crate::invalid("command diagnostics must be an array"));
                }
                validate_metrics(data.metrics.get())
                    .map_err(|_| crate::invalid("invalid command metrics"))?;
                let start = data.metrics.get().as_ptr() as usize - bytes.as_ptr() as usize;
                start..start + data.metrics.get().len()
            }
            (AvailabilityTag::Unavailable, None, Some(_)) => 0..0,
            _ => {
                return Err(crate::invalid(
                    "inconsistent command report availability fields",
                ));
            }
        };
        let start = envelope.report.get().as_ptr() as usize - bytes.as_ptr() as usize;
        let end = start + envelope.report.get().len();
        Ok(Self {
            key: envelope.key,
            command_state: envelope.command_state,
            outcome: envelope.outcome,
            recovery: envelope.recovery,
            readiness: envelope.readiness,
            publication: envelope.publication,
            bytes,
            report: start..end,
            metrics,
        })
    }
}

// Keep only one row's fixed witnesses. Escaped text uses serde_json's reusable
// scratch, then is discarded. Neither rows nor decoded text enter the owner.
#[cfg(unix)]
#[allow(
    clippy::too_many_lines,
    reason = "one closed streaming schema shares fixed-error scalar, array and object visitors"
)]
fn validate_metrics(raw: &str) -> Result<(), serde_json::Error> {
    // deserialize_any reaches our string visitor before serde can Debug-format
    // a wrong-type string. All rejected JSON scalars use static messages.
    macro_rules! reject_scalars {
        ($message:literal; $($method:ident($ty:ty)),* $(,)?) => {
            $(fn $method<E: serde::de::Error>(self, _: $ty) -> Result<Self::Value, E> {
                Err(E::custom($message))
            })*
            fn visit_unit<E: serde::de::Error>(self) -> Result<Self::Value, E> {
                Err(E::custom($message))
            }
        };
    }
    struct Count(u32);
    impl<'de> Deserialize<'de> for Count {
        fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
            struct Visitor;
            impl<'de> serde::de::Visitor<'de> for Visitor {
                type Value = Count;
                fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                    f.write_str("metric unsigned integer")
                }
                fn visit_u64<E: serde::de::Error>(self, value: u64) -> Result<Count, E> {
                    u32::try_from(value)
                        .map(Count)
                        .map_err(|_| E::custom("metric unsigned integer required"))
                }
                fn visit_i64<E: serde::de::Error>(self, value: i64) -> Result<Count, E> {
                    u32::try_from(value)
                        .map(Count)
                        .map_err(|_| E::custom("metric unsigned integer required"))
                }
                reject_scalars!("metric unsigned integer required"; visit_str(&str), visit_bool(bool), visit_f64(f64));
                fn visit_seq<A: serde::de::SeqAccess<'de>>(self, _: A) -> Result<Count, A::Error> {
                    Err(serde::de::Error::custom("metric unsigned integer required"))
                }
                fn visit_map<A: serde::de::MapAccess<'de>>(self, _: A) -> Result<Count, A::Error> {
                    Err(serde::de::Error::custom("metric unsigned integer required"))
                }
            }
            d.deserialize_any(Visitor)
        }
    }
    struct Number(f64);
    impl<'de> Deserialize<'de> for Number {
        fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
            struct Visitor;
            impl<'de> serde::de::Visitor<'de> for Visitor {
                type Value = Number;
                fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                    f.write_str("metric number")
                }
                #[allow(
                    clippy::cast_precision_loss,
                    reason = "matches Metric f64 deserialization"
                )]
                fn visit_u64<E: serde::de::Error>(self, value: u64) -> Result<Number, E> {
                    Ok(Number(value as f64))
                }
                #[allow(
                    clippy::cast_precision_loss,
                    reason = "matches Metric f64 deserialization"
                )]
                fn visit_i64<E: serde::de::Error>(self, value: i64) -> Result<Number, E> {
                    Ok(Number(value as f64))
                }
                fn visit_f64<E: serde::de::Error>(self, value: f64) -> Result<Number, E> {
                    Ok(Number(value))
                }
                reject_scalars!("metric number required"; visit_str(&str), visit_bool(bool));
                fn visit_seq<A: serde::de::SeqAccess<'de>>(self, _: A) -> Result<Number, A::Error> {
                    Err(serde::de::Error::custom("metric number required"))
                }
                fn visit_map<A: serde::de::MapAccess<'de>>(self, _: A) -> Result<Number, A::Error> {
                    Err(serde::de::Error::custom("metric number required"))
                }
            }
            d.deserialize_any(Visitor)
        }
    }
    struct Text;
    impl<'de> Deserialize<'de> for Text {
        fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
            struct Visitor;
            impl serde::de::Visitor<'_> for Visitor {
                type Value = Text;
                fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                    f.write_str("metric text")
                }
                fn visit_str<E: serde::de::Error>(self, _: &str) -> Result<Text, E> {
                    Ok(Text)
                }
            }
            d.deserialize_str(Visitor)
        }
    }
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct RowFields {
        step: Text,
        seq: Count,
        #[serde(deserialize_with = "required_iteration")]
        iter: Option<Count>,
        name: Text,
        value: Number,
    }
    fn required_iteration<'de, D: serde::Deserializer<'de>>(
        d: D,
    ) -> Result<Option<Count>, D::Error> {
        Option::<Count>::deserialize(d)
    }
    struct Row(RowFields);
    impl<'de> Deserialize<'de> for Row {
        fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
            struct Visitor;
            impl<'de> serde::de::Visitor<'de> for Visitor {
                type Value = Row;
                fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                    f.write_str("metric object")
                }
                reject_scalars!("metric object required"; visit_str(&str), visit_bool(bool), visit_i64(i64), visit_u64(u64), visit_f64(f64));
                fn visit_seq<A: serde::de::SeqAccess<'de>>(self, _: A) -> Result<Row, A::Error> {
                    Err(serde::de::Error::custom("metric object required"))
                }
                fn visit_map<A: serde::de::MapAccess<'de>>(self, map: A) -> Result<Row, A::Error> {
                    RowFields::deserialize(serde::de::value::MapAccessDeserializer::new(map))
                        .map(Row)
                }
            }
            d.deserialize_any(Visitor)
        }
    }
    struct Rows;
    impl<'de> Deserialize<'de> for Rows {
        fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
            struct Visitor;
            impl<'de> serde::de::Visitor<'de> for Visitor {
                type Value = Rows;
                fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                    f.write_str("metric array")
                }
                fn visit_seq<A: serde::de::SeqAccess<'de>>(
                    self,
                    mut a: A,
                ) -> Result<Rows, A::Error> {
                    while let Some(Row(row)) = a.next_element::<Row>()? {
                        if !row.value.0.is_finite()
                            || (row.value.0 == 0.0 && row.value.0.is_sign_negative())
                        {
                            return Err(serde::de::Error::custom(
                                "metric value must be finite and normalized",
                            ));
                        }
                        let _ = (row.step, row.seq.0, row.iter.map(|n| n.0), row.name);
                    }
                    Ok(Rows)
                }
                reject_scalars!("metric array required"; visit_str(&str), visit_bool(bool), visit_i64(i64), visit_u64(u64), visit_f64(f64));
                fn visit_map<A: serde::de::MapAccess<'de>>(self, _: A) -> Result<Rows, A::Error> {
                    Err(serde::de::Error::custom("metric array required"))
                }
            }
            d.deserialize_any(Visitor)
        }
    }
    serde_json::from_str::<Rows>(raw).map(|_| ())
}

#[cfg(unix)]
fn present<'de, D: serde::Deserializer<'de>, T: Deserialize<'de>>(
    deserializer: D,
) -> Result<Option<T>, D::Error> {
    T::deserialize(deserializer).map(Some)
}

fixed_enum!(RegistryCommandKind { Query, Mutation });
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RegistryCommand {
    pub registry_id: String,
    pub summary: String,
    pub kind: RegistryCommandKind,
    pub undoable: bool,
    pub cancellable: bool,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RegistryListResponse {
    pub session: SessionId,
    pub commands: Vec<RegistryCommand>,
    pub next: Option<Cursor>,
}
/// Registry schemas remain in their admitted original frame until explicitly decoded.
#[derive(Debug)]
pub struct RawRegistryDescription {
    bytes: Vec<u8>,
    range: std::ops::Range<usize>,
}
impl RawRegistryDescription {
    #[must_use]
    pub fn raw(&self) -> &str {
        std::str::from_utf8(&self.bytes[self.range.clone()]).unwrap_or("")
    }
    /// Explicit caller-owned schema materialization.
    /// # Errors
    /// Returns malformed JSON errors.
    pub fn decode(&self) -> Result<serde_json::Value, serde_json::Error> {
        serde_json::from_str(self.raw())
    }
    #[cfg(unix)]
    pub(crate) fn from_frame(
        bytes: Vec<u8>,
        range: std::ops::Range<usize>,
        session: SessionId,
        registry_id: &str,
    ) -> Result<Self, crate::error::ViewError> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Description<'a> {
            session: SessionId,
            registry_id: &'a str,
            #[serde(borrow)]
            metadata: &'a serde_json::value::RawValue,
            #[serde(borrow)]
            params_schema: &'a serde_json::value::RawValue,
            #[serde(borrow)]
            output_schema: &'a serde_json::value::RawValue,
        }
        let description: Description<'_> = serde_json::from_slice(&bytes[range.clone()])
            .map_err(|_| crate::invalid("invalid registry description"))?;
        if description.session != session {
            return Err(crate::invalid("registry description session mismatch"));
        }
        if description.registry_id != registry_id {
            return Err(crate::error::ViewError::new(
                crate::error::ErrorKind::InvalidRequest,
                "registry description command mismatch",
            ));
        }
        let _ = (
            description.registry_id,
            description.metadata,
            description.params_schema,
            description.output_schema,
        );
        Ok(Self { bytes, range })
    }
}

#[cfg(all(test, unix))]
mod command_raw_tests {
    use super::*;
    fn assert_fixed_unicode_type_error(position: &str, expected: &str) {
        let text = "\u{85}".repeat(1024);
        let raw = match position {
            "array" => format!("\"{text}\""),
            "row" => format!("[\"{text}\"]"),
            "seq" => format!(r#"[{{"step":"s","seq":"{text}","iter":null,"name":"m","value":0}}]"#),
            "iter" => format!(r#"[{{"step":"s","seq":0,"iter":"{text}","name":"m","value":0}}]"#),
            "value" => {
                format!(r#"[{{"step":"s","seq":0,"iter":null,"name":"m","value":"{text}"}}]"#)
            }
            _ => panic!("unknown fixture position"),
        };
        assert!(raw.as_bytes().windows(2).any(|bytes| bytes == [0xc2, 0x85]));
        assert!(!raw.contains(r"\u0085"));
        let error = match validate_metrics(&raw) {
            Err(error) => error.to_string(),
            Ok(()) => panic!("{position}: accepted a wrong-type string"),
        };
        // Never dump the hostile text in the failure log.
        assert!(
            error.len() < 128,
            "{position}: error text grew to {} bytes",
            error.len()
        );
        assert!(error.starts_with(expected), "{position}: wrong fixed error");
    }
    #[test]
    fn metric_seq_unicode_type_error_is_fixed() {
        assert_fixed_unicode_type_error("seq", "metric unsigned integer required");
    }
    #[test]
    fn metric_iter_unicode_type_error_is_fixed() {
        assert_fixed_unicode_type_error("iter", "metric unsigned integer required");
    }
    #[test]
    fn metric_value_unicode_type_error_is_fixed() {
        assert_fixed_unicode_type_error("value", "metric number required");
    }
    #[test]
    fn metric_array_unicode_type_error_is_fixed() {
        assert_fixed_unicode_type_error("array", "metric array required");
    }
    #[test]
    fn metric_row_unicode_type_error_is_fixed() {
        assert_fixed_unicode_type_error("row", "metric object required");
    }
    #[test]
    fn metric_numeric_boundaries_keep_unsigned_and_finite_semantics() {
        assert!(
            validate_metrics(
                r#"[{"step":"s","seq":4294967295,"iter":4294967295,"name":"m","value":-12.5}]"#
            )
            .is_ok()
        );
        for (seq, iter, value) in [
            ("1.0", "null", "0"),
            ("-0", "null", "0"),
            ("0", "4294967296", "0"),
            ("0", "-1", "0"),
            ("0", "1.0", "0"),
            ("0", "null", "-0.0"),
        ] {
            let raw =
                format!(r#"[{{"step":"s","seq":{seq},"iter":{iter},"name":"m","value":{value}}}]"#);
            assert!(validate_metrics(&raw).is_err(), "numeric boundary accepted");
        }
        assert!(
            validate_metrics(r#"[["s",0,null,"m",0]]"#).is_err(),
            "metric rows require objects"
        );
    }
    #[test]
    fn raw_metrics_borrows_exact_array_and_distinguishes_empty_from_unavailable() {
        eprintln!(
            "command report={}, response={}, raw={}, charged raw owner={}",
            std::mem::size_of::<CommandReport>(),
            std::mem::size_of::<CommandResponse>(),
            std::mem::size_of::<RawCommandResponse>(),
            crate::cache::encoded_owner_bytes::<RawCommandResponse>()
        );
        let metrics = r#"[ {"step":"s.\u03b1","seq":0,"iter":7,"name":"quote\"\\\n雪","value":0.0}, {"step":"s","seq":1,"iter":null,"name":"fraction","value":1.0000000000000002} ]"#;
        let data = format!(r#"{{"output":null,"diagnostics":[],"metrics":{metrics}}}"#);
        let raw = raw_data(&data).unwrap();
        assert_eq!(raw.raw_metrics(), Some(metrics));
        assert!(raw.raw_metrics().unwrap().as_ptr() >= raw.bytes.as_ptr());
        let CommandReportAvailability::Available { data } = raw.decode_report().unwrap() else {
            panic!("missing report")
        };
        assert_eq!(data.metrics[0].step, "s.α");
        assert_eq!(data.metrics[0].name, "quote\"\\\n雪");
        assert_eq!(data.metrics[0].iter, Some(7));
        assert_eq!(data.metrics[1].seq, 1);
        // Verify canonical float text without a lossy numeric round trip.
        assert!(raw.raw_metrics().unwrap().contains("1.0000000000000002"));
        assert_eq!(
            raw_data(r#"{"output":null,"diagnostics":[],"metrics":[]}"#)
                .unwrap()
                .raw_metrics(),
            Some("[]")
        );
        let bytes = br#"{"key":null,"command_state":null,"outcome":"rejected","recovery":"not_needed","readiness":"unavailable","publication":"detached","report":{"availability":"unavailable","reason":"resource_exhausted"}}"#.to_vec();
        let len = bytes.len();
        assert_eq!(
            RawCommandResponse::from_frame(bytes, 0..len, None)
                .unwrap()
                .raw_metrics(),
            None
        );
    }
    fn raw_data(data: &str) -> Result<RawCommandResponse, crate::error::ViewError> {
        let bytes = format!(r#"{{"key":null,"command_state":null,"outcome":"rejected","recovery":"not_needed","readiness":"unavailable","publication":"detached","report":{{"availability":"available","data":{data}}}}}"#).into_bytes();
        let len = bytes.len();
        RawCommandResponse::from_frame(bytes, 0..len, None)
    }
    #[test]
    fn metrics_are_required_and_strictly_validated_without_materialization() {
        let error = raw_data(r#"{"output":null,"diagnostics":[]}"#).unwrap_err();
        assert_eq!(error.kind, crate::error::ErrorKind::InvalidParams);
        assert_eq!(error.message, "invalid command report fields");
        for row in [
            "null",
            "true",
            "{}",
            r#"{"step":"s","seq":0,"name":"n","value":0}"#,
            r#"{"step":"s","seq":0,"iter":null,"name":"n","value":0,"extra":1}"#,
            r#"{"step":"s","seq":0,"seq":0,"iter":null,"name":"n","value":0}"#,
            r#"{"step":0,"seq":0,"iter":null,"name":"n","value":0}"#,
            r#"{"step":"s","seq":-1,"iter":null,"name":"n","value":0}"#,
            r#"{"step":"s","seq":4294967296,"iter":null,"name":"n","value":0}"#,
            r#"{"step":"s","seq":0,"iter":false,"name":"n","value":0}"#,
            r#"{"step":"s","seq":0,"iter":null,"name":[],"value":0}"#,
            r#"{"step":"s","seq":0,"iter":null,"name":"n","value":null}"#,
            r#"{"step":"s","seq":0,"iter":null,"name":"n","value":1e999}"#,
            r#"{"step":"s","seq":0,"iter":null,"name":"n","value":-0.0}"#,
        ] {
            let data = format!(r#"{{"output":null,"diagnostics":[],"metrics":[{row}]}}"#);
            let error = raw_data(&data).unwrap_err();
            assert_eq!(error.kind, crate::error::ErrorKind::InvalidParams, "{row}");
            assert_eq!(error.message, "invalid command metrics", "{row}");
        }
        for metrics in ["null", "{}", "true", "0", r#""[]""#] {
            let data = format!(r#"{{"output":null,"diagnostics":[],"metrics":{metrics}}}"#);
            assert_eq!(
                raw_data(&data).unwrap_err().message,
                "invalid command metrics"
            );
        }
    }
    #[test]
    fn complete_report_stays_raw_and_typed_decode_preserves_diagnostic_fields() {
        let session = SessionId([7; 16]);
        let key = ViewKey {
            session,
            design: 1,
            generation: 0,
            epoch: 2,
            revision: 0,
        };
        let mut diagnostic = sc_api::diag::Diagnostic::new(
            sc_api::diag::API0001,
            "invalid parameter with complete details",
        );
        diagnostic.step = Some("session_command.c1".into());
        diagnostic.epoch = Some(sc_core::id::Epoch(2));
        diagnostic.payload =
            serde_json::json!({"path":"parameter.field","values":[1,true,"nested"]});
        let response = CommandResponse {
            key: Some(key),
            command_state: (Some(key)).map(|view| crate::CommandStateKey { view, revision: 0 }),
            outcome: CommandOutcome::Rejected,
            recovery: CommandRecovery::NotNeeded,
            readiness: Readiness::Ready,
            publication: PublicationStatus::Closed,
            report: CommandReportAvailability::Available {
                data: CommandReport {
                    output: serde_json::json!([vec![true; 10_000], vec![false; 10_000]]),
                    diagnostics: vec![diagnostic.clone()],
                    metrics: Vec::new(),
                },
            },
        };
        let bytes = serde_json::to_vec(&response).unwrap();
        let capacity = bytes.capacity();
        let length = bytes.len();
        let owner = RawCommandResponse::from_frame(bytes, 0..length, Some(session)).unwrap();
        assert!(owner.raw_report().contains("parameter.field"));
        assert_eq!(owner.bytes.capacity(), capacity);
        let CommandReportAvailability::Available { data } = owner.decode_report().unwrap() else {
            panic!("missing complete report")
        };
        assert_eq!(
            serde_json::to_value(data.diagnostics).unwrap(),
            serde_json::to_value(vec![diagnostic]).unwrap()
        );
        assert_eq!(data.output[0].as_array().unwrap().len(), 10_000);
    }
    #[test]
    fn inconsistent_outcome_and_wrong_family_are_rejected_without_output_materialization() {
        let response = serde_json::json!({"key":null,"command_state":null,"outcome":"accepted","recovery":"failed","readiness":"invalid_current","publication":"closed","report":{"availability":"unavailable","reason":"resource_exhausted"}});
        let bytes = serde_json::to_vec(&response).unwrap();
        let length = bytes.len();
        let error = RawCommandResponse::from_frame(bytes, 0..length, None).unwrap_err();
        assert!(error.message.contains("inconsistent command outcome"));
        let bytes =
            br#"{"session":"07070707070707070707070707070707","commands":[],"next":null}"#.to_vec();
        let length = bytes.len();
        assert!(
            RawCommandResponse::from_frame(bytes, 0..length, None)
                .unwrap_err()
                .message
                .contains("envelope")
        );
    }
}

/// Availability of a requested tile layer whose projection has omissions.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LayerUnavailable {
    pub layer: crate::request::LayerKind,
    pub reason: String,
    pub partial: bool,
}

/// Metadata correlated with a canonical binary tile.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TechnologyLayer {
    pub id: u32,
    pub name: String,
    pub kind: TechnologyLayerKind,
    #[serde(deserialize_with = "required_nullable")]
    pub direction: Option<RoutingDirection>,
    /// Position in the complete source technology catalog, independent of visibility.
    pub stack_order: u32,
    /// A lower routing layer established by consistent via definitions.
    #[serde(deserialize_with = "required_nullable")]
    pub lower_routing_layer: Option<u32>,
    pub content: LayerContent,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TechnologyLayerKind {
    Routing,
    Cut,
    Masterslice,
    Overlap,
    Implant,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RoutingDirection {
    Horizontal,
    Vertical,
    Diag45,
    Diag135,
}

/// Source availability, not visibility or a promise of placed instances.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LayerContent {
    /// Source summaries have not been prepared (for example a die-only query).
    Unknown,
    /// Loaded library or design sources contain shapes on this layer.
    SourceGeometry,
    /// Loaded library and design sources contain no supported shapes on this layer.
    NoSourceGeometry,
}

fn required_nullable<'de, D: serde::Deserializer<'de>, T: Deserialize<'de>>(
    deserializer: D,
) -> Result<Option<T>, D::Error> {
    Option::<T>::deserialize(deserializer)
}

#[cfg(test)]
mod technology_tests {
    #[test]
    fn technology_semantics_are_required_and_closed() {
        let value = serde_json::json!({"id":0,"name":"wire","kind":"routing","direction":null,"stack_order":0,"lower_routing_layer":null,"content":"unknown"});
        assert!(serde_json::from_value::<super::TechnologyLayer>(value.clone()).is_ok());
        for field in [
            "kind",
            "direction",
            "stack_order",
            "lower_routing_layer",
            "content",
        ] {
            let mut missing = value.clone();
            missing.as_object_mut().unwrap().remove(field);
            let error = serde_json::from_value::<super::TechnologyLayer>(missing).unwrap_err();
            assert!(error.to_string().contains(field), "{error}");
        }
        let mut unknown = value;
        unknown["kind"] = serde_json::json!("guessed_metal");
        assert!(
            serde_json::from_value::<super::TechnologyLayer>(unknown)
                .unwrap_err()
                .to_string()
                .contains("unknown variant")
        );
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TileMetadata {
    pub tile_id: u64,
    pub unavailable_layers: Vec<LayerUnavailable>,
    pub technology_layers: Vec<TechnologyLayer>,
}

fn required_command_state<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> Result<Option<crate::CommandStateKey>, D::Error> {
    Option::<crate::CommandStateKey>::deserialize(d)
}

pub(crate) fn validate_command_authority(
    key: Option<ViewKey>,
    state: Option<crate::CommandStateKey>,
    readiness: Readiness,
) -> Result<(), &'static str> {
    if state.is_some_and(|state| Some(state.view) != key)
        || (matches!(
            readiness,
            Readiness::Ready | Readiness::RecoveryBaselinePending
        ) && (key.is_none() || state.is_none()))
        || (matches!(
            readiness,
            Readiness::InvalidCurrent | Readiness::Ended | Readiness::Unavailable
        ) && state.is_some())
    {
        return Err("inconsistent command state authority");
    }
    Ok(())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SessionStatusFields {
    session: SessionId,
    key: Option<ViewKey>,
    #[serde(deserialize_with = "required_command_state")]
    command_state: Option<crate::CommandStateKey>,
    mode: SessionMode,
    activity: SessionActivity,
    readiness: Readiness,
    publication: PublicationStatus,
    capabilities: Capabilities,
}
impl<'de> Deserialize<'de> for SessionStatus {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let fields = SessionStatusFields::deserialize(d)?;
        validate_command_authority(fields.key, fields.command_state, fields.readiness)
            .map_err(serde::de::Error::custom)?;
        if fields.key.is_some_and(|key| key.session != fields.session) {
            return Err(serde::de::Error::custom("status session mismatch"));
        }
        Ok(Self {
            session: fields.session,
            key: fields.key,
            command_state: fields.command_state,
            mode: fields.mode,
            activity: fields.activity,
            readiness: fields.readiness,
            publication: fields.publication,
            capabilities: fields.capabilities,
        })
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CommandResponseFields {
    key: Option<ViewKey>,
    #[serde(deserialize_with = "required_command_state")]
    command_state: Option<crate::CommandStateKey>,
    outcome: CommandOutcome,
    recovery: CommandRecovery,
    readiness: Readiness,
    publication: PublicationStatus,
    report: CommandReportAvailability,
}
impl<'de> Deserialize<'de> for CommandResponse {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let fields = CommandResponseFields::deserialize(d)?;
        validate_command_authority(fields.key, fields.command_state, fields.readiness)
            .map_err(serde::de::Error::custom)?;
        Ok(Self {
            key: fields.key,
            command_state: fields.command_state,
            outcome: fields.outcome,
            recovery: fields.recovery,
            readiness: fields.readiness,
            publication: fields.publication,
            report: fields.report,
        })
    }
}

#[cfg(test)]
mod command_state_tests {
    use super::*;
    #[test]
    fn command_state_is_required_exact_and_nullable_without_authority() {
        let view = ViewKey {
            session: SessionId([4; 16]),
            design: 1,
            generation: 0,
            epoch: 2,
            revision: 0,
        };
        let value = serde_json::json!({"key":view,"command_state":{"view":view,"revision":u64::MAX},"outcome":"accepted","recovery":"not_needed","readiness":"ready","publication":"queued","report":{"availability":"available","data":{"output":null,"diagnostics":[],"metrics":[]}}});
        let response: CommandResponse = serde_json::from_value(value.clone()).unwrap();
        assert_eq!(response.command_state.unwrap().revision, u64::MAX);
        let bytes = serde_json::to_vec(&value).unwrap();
        let length = bytes.len();
        let raw = RawCommandResponse::from_frame(bytes, 0..length, Some(view.session)).unwrap();
        assert_eq!(raw.command_state, response.command_state);
        assert_eq!(raw.raw_metrics(), Some("[]"));
        for mutation in 0..5 {
            let mut bad = value.clone();
            match mutation {
                0 => {
                    bad.as_object_mut().unwrap().remove("command_state");
                }
                1 => bad["command_state"]["view"]["epoch"] = serde_json::json!(3),
                2 => bad["command_state"]["unknown"] = serde_json::json!(0),
                3 => bad["command_state"]["revision"] = serde_json::json!(1.0),
                _ => bad["command_state"] = serde_json::Value::Null,
            }
            assert!(serde_json::from_value::<CommandResponse>(bad.clone()).is_err());
            let bytes = serde_json::to_vec(&bad).unwrap();
            let length = bytes.len();
            assert!(RawCommandResponse::from_frame(bytes, 0..length, Some(view.session)).is_err());
        }
        let mut unavailable = value;
        unavailable["key"] = serde_json::Value::Null;
        unavailable["command_state"] = serde_json::Value::Null;
        unavailable["readiness"] = serde_json::json!("ended");
        assert!(serde_json::from_value::<CommandResponse>(unavailable).is_ok());
        let status = SessionStatus::query_only(view.session, Some(view));
        let mut encoded = serde_json::to_value(status).unwrap();
        assert!(serde_json::from_value::<SessionStatus>(encoded.clone()).is_ok());
        encoded.as_object_mut().unwrap().remove("command_state");
        assert!(serde_json::from_value::<SessionStatus>(encoded).is_err());
    }
}
