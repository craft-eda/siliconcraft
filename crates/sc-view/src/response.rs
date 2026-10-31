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
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionStatus {
    pub session: SessionId,
    pub key: Option<ViewKey>,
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
    pub properties: Vec<Property>,
}

/// Successful writes expose only their accepted complete view identity.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CommandResponse {
    pub key: Option<ViewKey>,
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
    pub outcome: CommandOutcome,
    pub recovery: CommandRecovery,
    pub readiness: Readiness,
    pub publication: PublicationStatus,
    bytes: Vec<u8>,
    report: std::ops::Range<usize>,
}
impl RawCommandResponse {
    /// The complete tagged report, with no hidden materialized output tree.
    #[must_use]
    pub fn raw_report(&self) -> &str {
        std::str::from_utf8(&self.bytes[self.report.clone()]).unwrap_or("")
    }
    /// Materializes complete diagnostics and output in caller-owned allocations.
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
        match (report.availability, report.data, report.reason) {
            (AvailabilityTag::Available, Some(data), None) => {
                #[derive(Deserialize)]
                #[serde(deny_unknown_fields)]
                struct Data<'a> {
                    #[serde(borrow)]
                    output: &'a serde_json::value::RawValue,
                    #[serde(borrow)]
                    diagnostics: &'a serde_json::value::RawValue,
                }
                let data: Data<'_> = serde_json::from_str(data.get())
                    .map_err(|_| crate::invalid("invalid command report fields"))?;
                let _ = data.output;
                if !data.diagnostics.get().starts_with('[') {
                    return Err(crate::invalid("command diagnostics must be an array"));
                }
            }
            (AvailabilityTag::Unavailable, None, Some(_)) => (),
            _ => {
                return Err(crate::invalid(
                    "inconsistent command report availability fields",
                ));
            }
        }
        let start = envelope.report.get().as_ptr() as usize - bytes.as_ptr() as usize;
        let end = start + envelope.report.get().len();
        Ok(Self {
            key: envelope.key,
            outcome: envelope.outcome,
            recovery: envelope.recovery,
            readiness: envelope.readiness,
            publication: envelope.publication,
            bytes,
            report: start..end,
        })
    }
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
            outcome: CommandOutcome::Rejected,
            recovery: CommandRecovery::NotNeeded,
            readiness: Readiness::Ready,
            publication: PublicationStatus::Closed,
            report: CommandReportAvailability::Available {
                data: CommandReport {
                    output: serde_json::json!([vec![true; 10_000], vec![false; 10_000]]),
                    diagnostics: vec![diagnostic.clone()],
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
        let response = serde_json::json!({"key":null,"outcome":"accepted","recovery":"failed","readiness":"invalid_current","publication":"closed","report":{"availability":"unavailable","reason":"resource_exhausted"}});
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
pub struct TileMetadata {
    pub tile_id: u64,
    pub unavailable_layers: Vec<LayerUnavailable>,
}
