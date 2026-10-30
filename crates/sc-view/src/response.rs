//! Response envelopes for canonical query families.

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
    pub session: SessionId,
    pub key: Option<ViewKey>,
    pub limits: Limits,
    pub timing: crate::timing::TimingCapability,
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
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CommandResponse {
    pub key: ViewKey,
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
