//! Typed workstation requests. Registry payload validation belongs downstream.

pub use crate::observation::ObservationsQuery;
use crate::{
    LeaseId, ObjectId, RequestId, Validate, ViewKey,
    error::{ErrorKind, ViewError},
    invalid,
    limits::Limits,
};
use sc_core::geom::{Point as CorePoint, Rect as CoreRect};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

/// Supported protocol version. Both fields are required on the wire.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Version {
    pub major: u16,
    pub minor: u16,
}
impl Version {
    pub const CURRENT: Self = Self {
        major: 1,
        minor: 10,
    };
}
impl Validate for Version {
    fn validate(&self, _limits: &Limits) -> Result<(), ViewError> {
        if *self != Self::CURRENT {
            return Err(ViewError::new(
                ErrorKind::IncompatibleProtocol,
                format!(
                    "version {}.{} is unsupported; expected 1.10",
                    self.major, self.minor
                ),
            ));
        }
        Ok(())
    }
}

/// Opaque query-and-key-bound continuation token. Servers verify its binding.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Cursor(pub String);
impl Validate for Cursor {
    fn validate(&self, limits: &Limits) -> Result<(), ViewError> {
        bounded_string("cursor", &self.0, limits)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Hello {
    pub version: Version,
}
impl Validate for Hello {
    fn validate(&self, limits: &Limits) -> Result<(), ViewError> {
        self.version.validate(limits)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AcquireLatest {}
impl Validate for AcquireLatest {
    fn validate(&self, _limits: &Limits) -> Result<(), ViewError> {
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionStatus {}
impl Validate for SessionStatus {
    fn validate(&self, _: &Limits) -> Result<(), ViewError> {
        Ok(())
    }
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RegistryList {
    pub session: crate::SessionId,
    pub limit: u32,
    pub cursor: Option<Cursor>,
}
impl Validate for RegistryList {
    fn validate(&self, limits: &Limits) -> Result<(), ViewError> {
        page(self.limit, self.cursor.as_ref(), limits)
    }
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RegistryDescribe {
    pub session: crate::SessionId,
    pub registry_id: String,
}
impl Validate for RegistryDescribe {
    fn validate(&self, limits: &Limits) -> Result<(), ViewError> {
        bounded_string("registry_id", &self.registry_id, limits)
    }
}
pub type CancelCommand = CancelQuery;

macro_rules! lease_request {
    ($name:ident) => {
        #[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
        #[serde(deny_unknown_fields)]
        pub struct $name {
            pub lease: LeaseId,
            pub key: ViewKey,
        }
        impl Validate for $name {
            fn validate(&self, _limits: &Limits) -> Result<(), ViewError> {
                Ok(())
            }
        }
    };
}
lease_request!(RenewLease);
lease_request!(ReleaseLease);

/// Explicit wire values shared with the binary tile codec.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[repr(u16)]
pub enum LayerKind {
    Die = 1,
    Core = 2,
    Rows = 3,
    Instances = 4,
    Pins = 5,
    Blockages = 6,
    LogicalConnections = 7,
    Labels = 8,
    Density = 9,
    Routes = 10,
    Vias = 11,
    PowerPins = 12,
    CellObstructions = 13,
}
impl LayerKind {
    pub const ALL: [Self; 13] = [
        Self::Die,
        Self::Core,
        Self::Rows,
        Self::Instances,
        Self::Pins,
        Self::Blockages,
        Self::LogicalConnections,
        Self::Labels,
        Self::Density,
        Self::Routes,
        Self::Vias,
        Self::PowerPins,
        Self::CellObstructions,
    ];
    pub const COUNT: usize = Self::ALL.len();
    #[must_use]
    pub const fn tag(self) -> u16 {
        self as u16
    }
}

// sc-core geometry does not reject extra fields. Keep that wire policy local.
fn strict_rect<'de, D: Deserializer<'de>>(d: D) -> Result<CoreRect, D::Error> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Point {
        x: i32,
        y: i32,
    }
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Rect {
        lo: Point,
        hi: Point,
    }
    let rect = Rect::deserialize(d)?;
    Ok(CoreRect {
        lo: CorePoint {
            x: rect.lo.x,
            y: rect.lo.y,
        },
        hi: CorePoint {
            x: rect.hi.x,
            y: rect.hi.y,
        },
    })
}

/// Geometry bounds returned by a tile query.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TileBounds {
    Clipped,
    Source,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TileQuery {
    pub lease: LeaseId,
    pub key: ViewKey,
    #[serde(deserialize_with = "strict_rect")]
    pub rect: CoreRect,
    pub lod: u8,
    /// Minimum physical rectangle area in source DBU squared; zero requests full precision.
    pub min_area: u64,
    pub bounds: TileBounds,
    #[serde(deserialize_with = "bounded_layers")]
    pub layers: Vec<LayerKind>,
    pub max_records: u32,
}
fn bounded_layers<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<LayerKind>, D::Error> {
    struct Layers;
    impl<'de> serde::de::Visitor<'de> for Layers {
        type Value = Vec<LayerKind>;
        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("at most thirteen unique layers")
        }
        fn visit_seq<A: serde::de::SeqAccess<'de>>(
            self,
            mut seq: A,
        ) -> Result<Self::Value, A::Error> {
            let mut layers = Vec::with_capacity(LayerKind::COUNT);
            while let Some(layer) = seq.next_element()? {
                if layers.len() == LayerKind::COUNT || layers.contains(&layer) {
                    return Err(serde::de::Error::custom(
                        "layers must be unique and contain at most thirteen entries",
                    ));
                }
                layers.push(layer);
            }
            Ok(layers)
        }
    }
    d.deserialize_seq(Layers)
}
impl Validate for TileQuery {
    fn validate(&self, limits: &Limits) -> Result<(), ViewError> {
        if self.rect.lo.x > self.rect.hi.x || self.rect.lo.y > self.rect.hi.y {
            return Err(invalid("rect has inverted bounds"));
        }
        if self.lod > 3 {
            return Err(invalid("lod must be in 0..=3"));
        }
        if self.max_records == 0 || u64::from(self.max_records) > limits.tile_records.min(65536) {
            return Err(invalid(
                "max_records exceeds the configured or protocol limit",
            ));
        }
        if self.layers.len() > LayerKind::COUNT {
            return Err(invalid("too many layers"));
        }
        for (index, layer) in self.layers.iter().enumerate() {
            if self.layers[..index].contains(layer) {
                return Err(invalid("layers must be unique"));
            }
        }
        Ok(())
    }
}

macro_rules! page_request {
    ($name:ident { $($field:ident: $ty:ty),* $(,)? }) => {
        #[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
        #[serde(deny_unknown_fields)]
        pub struct $name {
            pub lease: LeaseId, pub key: ViewKey, pub limit: u32, pub cursor: Option<Cursor>,
            $(pub $field: $ty),*
        }
    }
}
page_request!(PropertiesQuery { object: ObjectId });
page_request!(HierarchyQuery { parent: Option<ObjectId> });
page_request!(SearchQuery { text: String });
page_request!(NetQuery { net: ObjectId });
pub use crate::timing::TimingQuery;
page_request!(HistoryQuery {});

fn page(limit: u32, cursor: Option<&Cursor>, limits: &Limits) -> Result<(), ViewError> {
    if limit == 0 || u64::from(limit) > limits.page_server_max.min(1024) {
        return Err(invalid("limit exceeds the configured or protocol limit"));
    }
    if let Some(cursor) = cursor {
        cursor.validate(limits)?;
    }
    Ok(())
}
macro_rules! validate_page {
    ($($name:ident),+) => { $(impl Validate for $name {
        fn validate(&self, limits: &Limits) -> Result<(), ViewError> { page(self.limit, self.cursor.as_ref(), limits) }
    })+ }
}
validate_page!(PropertiesQuery, HierarchyQuery, HistoryQuery);
impl Validate for SearchQuery {
    fn validate(&self, limits: &Limits) -> Result<(), ViewError> {
        page(self.limit, self.cursor.as_ref(), limits)?;
        bounded_string("text", &self.text, limits)
    }
}
impl Validate for NetQuery {
    fn validate(&self, limits: &Limits) -> Result<(), ViewError> {
        page(self.limit, self.cursor.as_ref(), limits)?;
        if self.net.kind != crate::ObjectKind::Net {
            return Err(invalid("net.kind must be net"));
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CommandRequest {
    pub expected: ViewKey,
    pub registry_id: String,
    pub params: Value,
    pub knob_overrides: BTreeMap<String, Value>,
}
impl Validate for CommandRequest {
    fn validate(&self, limits: &Limits) -> Result<(), ViewError> {
        bounded_string("registry_id", &self.registry_id, limits)?;
        if self.registry_id.is_empty() {
            return Err(invalid("registry_id must not be empty"));
        }
        validate_value(&self.params, limits)?;
        for (key, value) in &self.knob_overrides {
            bounded_string("knob_overrides key", key, limits)?;
            validate_value(value, limits)?;
        }
        Ok(())
    }
}

macro_rules! expected_request {
    ($($name:ident),+) => { $(
        #[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
        #[serde(deny_unknown_fields)]
        pub struct $name { pub expected: crate::CommandStateKey }
        impl Validate for $name { fn validate(&self, _limits: &Limits) -> Result<(), ViewError> { Ok(()) } }
    )+ }
}
expected_request!(Undo, Redo);

/// Cancels a request with a nonzero ID. Zero is reserved for notifications.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CancelQuery {
    pub request: RequestId,
}
impl Validate for CancelQuery {
    fn validate(&self, _limits: &Limits) -> Result<(), ViewError> {
        if self.request.0 == 0 {
            return Err(invalid("request must be nonzero"));
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "method",
    content = "params",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum Request {
    Hello(Hello),
    SessionStatus(SessionStatus),
    ObservationsQuery(ObservationsQuery),
    RegistryList(RegistryList),
    RegistryDescribe(RegistryDescribe),
    CancelCommand(CancelCommand),
    AcquireLatest(AcquireLatest),
    RenewLease(RenewLease),
    ReleaseLease(ReleaseLease),
    TileQuery(TileQuery),
    PropertiesQuery(PropertiesQuery),
    HierarchyQuery(HierarchyQuery),
    SearchQuery(SearchQuery),
    NetQuery(NetQuery),
    TimingQuery(TimingQuery),
    HistoryQuery(HistoryQuery),
    CommandRequest(CommandRequest),
    Undo(Undo),
    Redo(Redo),
    CancelQuery(CancelQuery),
}
impl Validate for Request {
    fn validate(&self, limits: &Limits) -> Result<(), ViewError> {
        match self {
            Self::Hello(v) => v.validate(limits),
            Self::SessionStatus(v) => v.validate(limits),
            Self::ObservationsQuery(v) => v.validate(limits),
            Self::RegistryList(v) => v.validate(limits),
            Self::RegistryDescribe(v) => v.validate(limits),
            Self::CancelCommand(v) | Self::CancelQuery(v) => v.validate(limits),
            Self::AcquireLatest(v) => v.validate(limits),
            Self::RenewLease(v) => v.validate(limits),
            Self::ReleaseLease(v) => v.validate(limits),
            Self::TileQuery(v) => v.validate(limits),
            Self::PropertiesQuery(v) => v.validate(limits),
            Self::HierarchyQuery(v) => v.validate(limits),
            Self::SearchQuery(v) => v.validate(limits),
            Self::NetQuery(v) => v.validate(limits),
            Self::TimingQuery(v) => v.validate(limits),
            Self::HistoryQuery(v) => v.validate(limits),
            Self::CommandRequest(v) => v.validate(limits),
            Self::Undo(v) => v.validate(limits),
            Self::Redo(v) => v.validate(limits),
        }
    }
}

fn bounded_string(field: &str, value: &str, limits: &Limits) -> Result<(), ViewError> {
    if u64::try_from(value.len()).unwrap_or(u64::MAX) > limits.string_bytes.min(4096) {
        return Err(invalid(format!(
            "{field} exceeds the configured or protocol string limit"
        )));
    }
    Ok(())
}
fn validate_value(value: &Value, limits: &Limits) -> Result<(), ViewError> {
    match value {
        Value::String(text) => bounded_string("params string", text, limits),
        Value::Array(items) => {
            for value in items {
                validate_value(value, limits)?;
            }
            Ok(())
        }
        Value::Object(fields) => {
            for (key, value) in fields {
                bounded_string("params key", key, limits)?;
                validate_value(value, limits)?;
            }
            Ok(())
        }
        _ => Ok(()),
    }
}
