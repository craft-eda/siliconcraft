//! Bounded version 1 frame encoding and incremental decoding.
use crate::{
    error::{ErrorKind, ViewError},
    limits::Limits,
};

const HEADER: usize = 24;
const HARD_MAX: usize = 8_388_608;
/// Fixed storage needed to inspect and admit a frame before allocating payload.
pub const HEADER_BYTES: usize = HEADER;
fn err(kind: ErrorKind, message: &str) -> ViewError {
    ViewError::new(kind, message)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FrameKind {
    Json,
    Tile,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Frame {
    pub kind: FrameKind,
    pub request_id: u64,
    pub payload: Vec<u8>,
}

/// Validated raw boundary, independent of directional JSON-RPC validation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FrameHeader {
    pub kind: FrameKind,
    pub request_id: u64,
    pub payload_bytes: usize,
}
impl FrameHeader {
    /// Inspect an entire fixed header without allocating payload storage.
    ///
    /// # Errors
    /// Rejects unknown framing, reserved bits and oversized advertised lengths.
    pub fn decode(bytes: &[u8; HEADER], limits: &Limits) -> Result<Self, ViewError> {
        if &bytes[..4] != b"SCVW" {
            return Err(err(ErrorKind::InvalidRequest, "invalid frame magic"));
        }
        if bytes[4..8] != [1, 0, 0, 0] {
            return Err(err(
                ErrorKind::IncompatibleProtocol,
                "unsupported protocol version",
            ));
        }
        let kind = match bytes[8] {
            1 => FrameKind::Json,
            2 => FrameKind::Tile,
            _ => return Err(err(ErrorKind::InvalidRequest, "unknown frame kind")),
        };
        if bytes[9..12] != [0; 3] {
            return Err(err(
                ErrorKind::InvalidRequest,
                "nonzero frame flags or reserved bits",
            ));
        }
        let payload_bytes =
            u32::from_le_bytes([bytes[12], bytes[13], bytes[14], bytes[15]]) as usize;
        let request_id = u64::from_le_bytes([
            bytes[16], bytes[17], bytes[18], bytes[19], bytes[20], bytes[21], bytes[22], bytes[23],
        ]);
        let header = Self {
            kind,
            request_id,
            payload_bytes,
        };
        header.encode(limits)?;
        Ok(header)
    }
    /// Encode a validated boundary without copying or parsing the payload.
    ///
    /// # Errors
    /// Rejects lengths exceeding the configured and protocol bounds.
    pub fn encode(self, limits: &Limits) -> Result<[u8; HEADER], ViewError> {
        if self.payload_bytes as u64 > limits.frame_bytes.min(HARD_MAX as u64) {
            return Err(err(
                ErrorKind::ResourceExhausted,
                "frame payload exceeds limit",
            ));
        }
        if self.kind == FrameKind::Json && self.payload_bytes as u64 > limits.json_bytes {
            return Err(err(
                ErrorKind::ResourceExhausted,
                "JSON payload exceeds limit",
            ));
        }
        let mut out = [0; HEADER];
        out[..8].copy_from_slice(b"SCVW\x01\0\0\0");
        out[8] = if self.kind == FrameKind::Json { 1 } else { 2 };
        let payload_bytes = u32::try_from(self.payload_bytes)
            .map_err(|_| err(ErrorKind::ResourceExhausted, "frame payload exceeds limit"))?;
        out[12..16].copy_from_slice(&payload_bytes.to_le_bytes());
        out[16..24].copy_from_slice(&self.request_id.to_le_bytes());
        Ok(out)
    }
}

fn validate_json(payload: &[u8], id: u64) -> Result<(), ViewError> {
    use serde::{
        Deserialize, Deserializer,
        de::{MapAccess, Visitor},
    };
    use serde_json::value::RawValue;
    use std::borrow::Cow;
    #[derive(Default)]
    struct Fields<'a> {
        id: Option<&'a RawValue>,
        version: Option<&'a RawValue>,
        error: Option<&'a RawValue>,
        has_result: bool,
    }
    impl<'de> Deserialize<'de> for Fields<'de> {
        fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
            struct FieldsVisitor;
            impl<'de> Visitor<'de> for FieldsVisitor {
                type Value = Fields<'de>;
                fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                    f.write_str("a JSON object")
                }
                fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<Self::Value, M::Error> {
                    let mut fields = Fields::default();
                    while let Some(key) = map.next_key::<Cow<'de, str>>()? {
                        let value = map.next_value::<&RawValue>()?;
                        match key.as_ref() {
                            "id" => fields.id = Some(value),
                            "jsonrpc" => fields.version = Some(value),
                            "error" => fields.error = Some(value),
                            "result" => fields.has_result = true,
                            _ => (),
                        }
                    }
                    Ok(fields)
                }
            }
            d.deserialize_map(FieldsVisitor)
        }
    }
    #[derive(Deserialize)]
    struct Failure<'a> {
        code: i64,
        #[serde(borrow)]
        message: Cow<'a, str>,
    }
    let raw: &RawValue = serde_json::from_slice(payload)
        .map_err(|_| err(ErrorKind::Parse, "invalid JSON payload"))?;
    if !raw.get().starts_with('{') {
        return Err(err(
            ErrorKind::InvalidRequest,
            "JSON payload must be an object",
        ));
    }
    let obj: Fields<'_> = serde_json::from_slice(payload)
        .map_err(|_| err(ErrorKind::InvalidRequest, "JSON payload must be an object"))?;
    match obj.id {
        None if id == 0 => Ok(()),
        Some(raw)
            if raw.get() == "null"
                && id == 0
                && obj
                    .version
                    .and_then(|v| serde_json::from_str::<Cow<'_, str>>(v.get()).ok())
                    .as_deref()
                    == Some("2.0")
                && !obj.has_result
                && obj.error.is_some_and(|e| {
                    serde_json::from_str::<Failure<'_>>(e.get()).is_ok_and(|e| {
                        let _ = (e.code, e.message);
                        true
                    })
                }) =>
        {
            Ok(())
        }
        Some(raw)
            if id != 0
                && serde_json::from_str::<Cow<'_, str>>(raw.get())
                    .is_ok_and(|s| s == id.to_string()) =>
        {
            Ok(())
        }
        _ => Err(err(
            ErrorKind::InvalidRequest,
            "JSON id does not match frame request id",
        )),
    }
}
/// Encodes a frame in canonical version 1 form.
///
/// # Errors
/// Rejects oversized payloads and invalid JSON IDs.
pub fn encode_frame(frame: &Frame, limits: &Limits) -> Result<Vec<u8>, ViewError> {
    if frame.payload.len() as u64 > limits.frame_bytes.min(HARD_MAX as u64) {
        return Err(err(
            ErrorKind::ResourceExhausted,
            "frame payload exceeds limit",
        ));
    }
    if frame.kind == FrameKind::Json {
        if frame.payload.len() as u64 > limits.json_bytes {
            return Err(err(
                ErrorKind::ResourceExhausted,
                "JSON payload exceeds limit",
            ));
        }
        validate_json(&frame.payload, frame.request_id)?;
    }
    let mut out = Vec::new();
    out.extend_from_slice(b"SCVW\x01\0\0\0");
    out.push(match frame.kind {
        FrameKind::Json => 1,
        FrameKind::Tile => 2,
    });
    out.extend_from_slice(&[0; 3]);
    out.extend_from_slice(
        &u32::try_from(frame.payload.len())
            .map_err(|_| err(ErrorKind::ResourceExhausted, "frame payload exceeds limit"))?
            .to_le_bytes(),
    );
    out.extend_from_slice(&frame.request_id.to_le_bytes());
    out.extend_from_slice(&frame.payload);
    Ok(out)
}

/// Incremental decoder. `feed_partial` yields at most one frame and reports consumed bytes.
pub struct FrameDecoder {
    header: [u8; HEADER],
    header_len: usize,
    payload: Vec<u8>,
    expected: usize,
    kind: FrameKind,
    id: u64,
    frame_limit: usize,
    json_limit: usize,
    batch_limit: u64,
    failed: bool,
}
impl FrameDecoder {
    #[must_use]
    pub fn new(limits: &Limits) -> Self {
        Self {
            header: [0; HEADER],
            header_len: 0,
            payload: Vec::new(),
            expected: 0,
            kind: FrameKind::Json,
            id: 0,
            frame_limit: usize::try_from(limits.frame_bytes)
                .unwrap_or(usize::MAX)
                .min(HARD_MAX),
            json_limit: usize::try_from(limits.json_bytes)
                .unwrap_or(usize::MAX)
                .min(HARD_MAX),
            batch_limit: limits.requests_per_client,
            failed: false,
        }
    }
    #[must_use]
    pub fn buffered_bytes(&self) -> usize {
        self.header_len + self.payload.len()
    }
    /// Called only by the client after its checked header has prepaid exact response credit.
    pub(crate) fn reserve_admitted_payload(&mut self) -> Result<(), ViewError> {
        self.payload
            .try_reserve_exact(self.expected.saturating_sub(self.payload.len()))
            .map_err(|_| {
                err(
                    ErrorKind::ResourceExhausted,
                    "cannot reserve admitted frame payload",
                )
            })
    }
    /// Consumes a prefix and returns at most one complete frame.
    ///
    /// # Errors
    /// Rejects malformed or oversized frames.
    pub fn feed_partial(&mut self, bytes: &[u8]) -> Result<(usize, Option<Frame>), ViewError> {
        if self.failed {
            return Err(err(ErrorKind::InvalidRequest, "decoder is closed"));
        }
        let result = self.decode_partial(bytes);
        if result.is_err() {
            self.failed = true;
            self.header_len = 0;
            self.payload = Vec::new();
        }
        result
    }
    fn decode_partial(&mut self, bytes: &[u8]) -> Result<(usize, Option<Frame>), ViewError> {
        let mut pos = 0;
        if self.header_len < HEADER {
            let n = (HEADER - self.header_len).min(bytes.len());
            self.header[self.header_len..self.header_len + n].copy_from_slice(&bytes[..n]);
            self.header_len += n;
            pos += n;
            if self.header_len < HEADER {
                return Ok((pos, None));
            }
            if &self.header[..4] != b"SCVW" {
                return Err(err(ErrorKind::InvalidRequest, "invalid frame magic"));
            }
            if self.header[4..8] != [1, 0, 0, 0] {
                return Err(err(
                    ErrorKind::IncompatibleProtocol,
                    "unsupported protocol version",
                ));
            }
            self.kind = match self.header[8] {
                1 => FrameKind::Json,
                2 => FrameKind::Tile,
                _ => return Err(err(ErrorKind::InvalidRequest, "unknown frame kind")),
            };
            if self.header[9..12] != [0, 0, 0] {
                return Err(err(
                    ErrorKind::InvalidRequest,
                    "nonzero frame flags or reserved bits",
                ));
            }
            self.expected = u32::from_le_bytes([
                self.header[12],
                self.header[13],
                self.header[14],
                self.header[15],
            ]) as usize;
            self.id = u64::from_le_bytes([
                self.header[16],
                self.header[17],
                self.header[18],
                self.header[19],
                self.header[20],
                self.header[21],
                self.header[22],
                self.header[23],
            ]);
            if self.expected > self.frame_limit
                || (self.kind == FrameKind::Json && self.expected > self.json_limit)
            {
                return Err(err(
                    ErrorKind::ResourceExhausted,
                    "frame payload exceeds limit",
                ));
            }
        }
        let n = (self.expected - self.payload.len()).min(bytes.len() - pos);
        self.payload.extend_from_slice(&bytes[pos..pos + n]);
        pos += n;
        if self.payload.len() != self.expected {
            return Ok((pos, None));
        }
        if self.kind == FrameKind::Json {
            validate_json(&self.payload, self.id)?;
        }
        let frame = Frame {
            kind: self.kind,
            request_id: self.id,
            payload: std::mem::take(&mut self.payload),
        };
        self.header_len = 0;
        self.expected = 0;
        Ok((pos, Some(frame)))
    }
    /// Decodes a batch of at most the configured in-flight request limit.
    /// For larger batches, use `feed_partial`. A rejected batch closes the decoder.
    ///
    /// # Errors
    /// Rejects oversized batches and malformed frames.
    pub fn feed(&mut self, bytes: &[u8]) -> Result<Vec<Frame>, ViewError> {
        if bytes.len() > self.frame_limit + HEADER {
            return Err(err(
                ErrorKind::ResourceExhausted,
                "frame batch exceeds limit; use feed_partial",
            ));
        }
        let mut out = Vec::new();
        let mut pos = 0;
        while pos < bytes.len() {
            let (n, frame) = self.feed_partial(&bytes[pos..])?;
            pos += n;
            if let Some(frame) = frame {
                if out.len() as u64 >= self.batch_limit {
                    self.failed = true;
                    self.header_len = 0;
                    self.payload = Vec::new();
                    return Err(err(
                        ErrorKind::ResourceExhausted,
                        "frame batch exceeds completed-frame limit; use feed_partial",
                    ));
                }
                out.push(frame);
            }
        }
        Ok(out)
    }
    /// Reports an incomplete frame at EOF.
    ///
    /// # Errors
    /// Rejects incomplete input or a failed decoder.
    pub fn finish(&self) -> Result<(), ViewError> {
        if self.buffered_bytes() != 0 {
            Err(err(ErrorKind::Parse, "truncated frame at EOF"))
        } else if self.failed {
            Err(err(ErrorKind::InvalidRequest, "decoder is closed"))
        } else {
            Ok(())
        }
    }
}
