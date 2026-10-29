//! Borrowed JSON-RPC request envelopes. Method parameters remain raw until dispatch.
use crate::{
    RequestId,
    error::{ErrorKind, ViewError},
    limits::Limits,
};
use serde::{
    Deserialize, Deserializer,
    de::{MapAccess, Visitor},
};
use serde_json::value::RawValue;
use std::{borrow::Cow, fmt};

#[derive(Debug)]
pub struct Request<'a> {
    pub id: RequestId,
    pub method: Cow<'a, str>,
    pub params: Option<&'a RawValue>,
}
#[derive(Debug)]
pub struct Failure {
    pub id: Option<RequestId>,
    pub error: ViewError,
}
/// A valid notification is deliberately unsupported and receives no response.
#[derive(Debug)]
pub enum Incoming<'a> {
    Request(Request<'a>),
    Notification,
}
#[derive(Default)]
struct Fields<'a> {
    version: Option<&'a RawValue>,
    id: Option<&'a RawValue>,
    method: Option<&'a RawValue>,
    params: Option<&'a RawValue>,
    invalid: bool,
    duplicate_id: bool,
}
impl<'de> Deserialize<'de> for Fields<'de> {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct FieldsVisitor;
        impl<'de> Visitor<'de> for FieldsVisitor {
            type Value = Fields<'de>;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a request object")
            }
            fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<Self::Value, M::Error> {
                let mut fields = Fields::default();
                while let Some(key) = map.next_key::<Cow<'de, str>>()? {
                    let value = map.next_value::<&RawValue>()?;
                    let slot = match key.as_ref() {
                        "jsonrpc" => &mut fields.version,
                        "id" => &mut fields.id,
                        "method" => &mut fields.method,
                        "params" => &mut fields.params,
                        _ => {
                            fields.invalid = true;
                            continue;
                        }
                    };
                    if slot.replace(value).is_some() {
                        fields.invalid = true;
                        fields.duplicate_id |= key == "id";
                    }
                }
                Ok(fields)
            }
        }
        d.deserialize_map(FieldsVisitor)
    }
}
fn fail(id: Option<RequestId>, kind: ErrorKind, message: &str) -> Failure {
    Failure {
        id,
        error: ViewError::new(kind, message),
    }
}
/// Decode a complete trustworthy frame without building a generic JSON tree.
///
/// # Errors
/// Returns the detectable ID and a typed parse or request error.
pub fn decode<'a>(
    payload: &'a [u8],
    header_id: u64,
    limits: &Limits,
) -> Result<Incoming<'a>, Failure> {
    if payload.len() as u64 > limits.json_bytes {
        return Err(fail(
            None,
            ErrorKind::ResourceExhausted,
            "JSON payload exceeds limit",
        ));
    }
    // This first pass checks all JSON syntax, including parameters of rejected methods.
    let raw: &RawValue = serde_json::from_slice(payload)
        .map_err(|_| fail(None, ErrorKind::Parse, "invalid JSON payload"))?;
    if !raw.get().starts_with('{') {
        return Err(fail(
            None,
            ErrorKind::InvalidRequest,
            "request must be an object; batches are unsupported",
        ));
    }
    let fields: Fields<'a> = serde_json::from_slice(payload)
        .map_err(|_| fail(None, ErrorKind::InvalidRequest, "invalid request fields"))?;
    if fields.duplicate_id {
        return Err(fail(
            None,
            ErrorKind::InvalidRequest,
            "duplicate request id field",
        ));
    }
    let id = if let Some(raw) = fields.id {
        let text: Cow<'_, str> = serde_json::from_str(raw.get())
            .map_err(|_| fail(None, ErrorKind::InvalidRequest, "invalid request id"))?;
        if header_id == 0 || text != header_id.to_string() {
            return Err(fail(
                None,
                ErrorKind::InvalidRequest,
                "JSON id does not match frame request id",
            ));
        }
        Some(RequestId(header_id))
    } else {
        None
    };
    if fields.invalid {
        return Err(fail(
            id,
            ErrorKind::InvalidRequest,
            "unknown or duplicate request field",
        ));
    }
    let version: Option<Cow<'_, str>> = fields
        .version
        .and_then(|raw| serde_json::from_str(raw.get()).ok());
    if version.as_deref() != Some("2.0") {
        return Err(fail(id, ErrorKind::InvalidRequest, "jsonrpc must be 2.0"));
    }
    let method: Cow<'a, str> = fields
        .method
        .and_then(|raw| serde_json::from_str(raw.get()).ok())
        .ok_or_else(|| fail(id, ErrorKind::InvalidRequest, "method must be a string"))?;
    let Some(id) = id else {
        if header_id != 0 {
            return Err(fail(
                None,
                ErrorKind::InvalidRequest,
                "JSON id does not match frame request id",
            ));
        }
        return Ok(Incoming::Notification);
    };
    if method.len() as u64 > limits.string_bytes {
        return Err(fail(
            Some(id),
            ErrorKind::InvalidRequest,
            "method exceeds string limit",
        ));
    }
    let params = fields.params;
    if params.is_some_and(|p| !p.get().starts_with('{')) {
        return Err(fail(
            Some(id),
            ErrorKind::InvalidParams,
            "params must be an object",
        ));
    }
    Ok(Incoming::Request(Request { id, method, params }))
}
