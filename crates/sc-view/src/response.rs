//! Response envelopes. Detailed analysis projections are capability-versioned later.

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
