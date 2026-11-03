//! Count, admit, then encode directly into the final charged output buffer.
use super::{Connection, Output, Shared, error, exhausted, output};
use crate::view::TileOutput;
use sc_kernel::Job;
use sc_view::{
    error::{ErrorKind, ViewError},
    frame::{FrameHeader, FrameKind, HEADER_BYTES},
    limits::Limits,
    tile::{TileRecord, encode_tile_checked},
};
use serde::Serialize;
use std::{
    io::{self, Write},
    sync::Arc,
    time::Instant,
};

pub(super) trait Target {
    fn budget(&self) -> &Arc<output::Budget>;
    fn control(&self, id: u64) -> bool;
    fn deadline(&self, id: u64) -> Option<Instant>;
}
impl Target for Connection {
    fn budget(&self) -> &Arc<output::Budget> {
        &self.output_budget
    }
    fn control(&self, id: u64) -> bool {
        self.active.iter().any(|a| a.id == id && a.control)
    }
    fn deadline(&self, id: u64) -> Option<Instant> {
        self.active.iter().find(|a| a.id == id).map(|a| a.deadline)
    }
}
pub(super) struct Context {
    budget: Arc<output::Budget>,
    control: bool,
    deadline: Option<Instant>,
}
impl Context {
    pub(super) fn new(c: &Connection, id: u64) -> Self {
        Self {
            budget: Arc::clone(&c.output_budget),
            control: c.control(id),
            deadline: c.deadline(id),
        }
    }
}
impl Target for Context {
    fn budget(&self) -> &Arc<output::Budget> {
        &self.budget
    }
    fn control(&self, _id: u64) -> bool {
        self.control
    }
    fn deadline(&self, _id: u64) -> Option<Instant> {
        self.deadline
    }
}
#[derive(Clone, Copy)]
struct Work<'a> {
    job: Option<&'a Job>,
    deadline: Option<Instant>,
}
impl Work<'_> {
    fn check(self) -> Result<(), ViewError> {
        if self
            .deadline
            .is_some_and(|deadline| super::now() >= deadline)
        {
            if let Some(job) = self.job {
                job.cancel();
            }
            return Err(error(
                ErrorKind::Cancelled,
                "query deadline expired during encoding",
            ));
        }
        if self.job.is_some_and(Job::is_cancelled) {
            return Err(error(
                ErrorKind::Cancelled,
                "view query cancelled during encoding",
            ));
        }
        Ok(())
    }
}

#[derive(Serialize)]
struct Success<'a, T> {
    jsonrpc: &'static str,
    id: String,
    result: &'a T,
}
#[derive(Serialize)]
struct ErrorBody<'a> {
    code: i32,
    message: &'a str,
    data: &'a ViewError,
}
#[derive(Serialize)]
struct Failure<'a> {
    jsonrpc: &'static str,
    id: Option<String>,
    error: ErrorBody<'a>,
}
struct Counter<'a> {
    len: usize,
    max: usize,
    work: Work<'a>,
}
impl Write for Counter<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.work.check().map_err(io::Error::other)?;
        self.len = self
            .len
            .checked_add(bytes.len())
            .filter(|len| *len <= self.max)
            .ok_or_else(|| io::Error::other("encoded JSON exceeds limit"))?;
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
struct CheckedWriter<'a, 'b> {
    buffer: &'a mut [u8],
    work: Work<'b>,
}
impl Write for CheckedWriter<'_, '_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.work.check().map_err(io::Error::other)?;
        self.buffer.write(bytes)
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
fn encoding_error(work: Work<'_>) -> ViewError {
    work.check()
        .err()
        .unwrap_or_else(|| exhausted("encoded response exceeds byte limit"))
}
fn size<T: Serialize>(s: &Shared, value: &T, work: Work<'_>) -> Result<usize, ViewError> {
    let mut counter = Counter {
        len: 0,
        max: usize::try_from(s.limits.json_bytes).unwrap_or(usize::MAX),
        work,
    };
    serde_json::to_writer(&mut counter, value).map_err(|_| encoding_error(work))?;
    Ok(counter.len)
}
fn admitted(
    s: &Shared,
    c: &impl Target,
    id: u64,
    len: usize,
    failure: bool,
) -> Result<Output, ViewError> {
    let claim = if failure {
        c.budget().claim_failure(s, len, c.control(id))?
    } else {
        c.budget().claim(s, len, c.control(id))?
    };
    let mut bytes = Vec::new();
    bytes
        .try_reserve_exact(len)
        .map_err(|_| exhausted("cannot allocate encoded output"))?;
    bytes.resize(len, 0);
    Ok(Output {
        bytes,
        written: 0,
        id,
        completion: true,
        _claim: claim,
    })
}
fn encode<T: Serialize>(
    s: &Shared,
    c: &impl Target,
    id: u64,
    value: &T,
    job: Option<&Job>,
    failure: bool,
) -> Result<Output, ViewError> {
    let work = Work {
        job,
        deadline: job.and(c.deadline(id)),
    };
    let len = size(s, value, work)?;
    let header = FrameHeader {
        kind: FrameKind::Json,
        request_id: id,
        payload_bytes: len,
    }
    .encode(&s.limits)?;
    let total = len
        .checked_add(HEADER_BYTES)
        .ok_or_else(|| exhausted("encoded response size overflow"))?;
    let mut out = admitted(s, c, id, total, failure)?;
    out.bytes[..HEADER_BYTES].copy_from_slice(&header);
    serde_json::to_writer(
        CheckedWriter {
            buffer: &mut out.bytes[HEADER_BYTES..],
            work,
        },
        value,
    )
    .map_err(|_| encoding_error(work))?;
    Ok(out)
}
pub(super) fn success<T: Serialize>(
    s: &Shared,
    c: &impl Target,
    id: u64,
    data: &T,
    job: Option<&Job>,
) -> Result<Output, ViewError> {
    encode(
        s,
        c,
        id,
        &Success {
            jsonrpc: "2.0",
            id: id.to_string(),
            result: data,
        },
        job,
        false,
    )
}
pub(super) fn failure(
    s: &Shared,
    c: &impl Target,
    id: u64,
    mut failure: ViewError,
    job: Option<&Job>,
) -> Result<Output, ViewError> {
    // Preserve typed identity and kind while bounding error text on UTF-8 boundaries.
    let bound = usize::try_from(s.limits.string_bytes).unwrap_or(usize::MAX);
    if failure.message.len() > bound {
        let mut end = bound;
        while !failure.message.is_char_boundary(end) {
            end -= 1;
        }
        failure.message.truncate(end);
    }
    encode(
        s,
        c,
        id,
        &Failure {
            jsonrpc: "2.0",
            id: (id != 0).then(|| id.to_string()),
            error: ErrorBody {
                code: failure.kind.code(),
                message: &failure.message,
                data: &failure,
            },
        },
        job,
        true,
    )
}
pub(super) fn tile(
    s: &Shared,
    c: &impl Target,
    id: u64,
    data: &TileOutput,
    job: &Job,
) -> Result<Output, ViewError> {
    let envelope = Success {
        jsonrpc: "2.0",
        id: id.to_string(),
        result: &data.metadata,
    };
    let work = Work {
        job: Some(job),
        deadline: c.deadline(id),
    };
    let json_len = size(s, &envelope, work)?;
    let tile_len = data
        .tile
        .records
        .len()
        .checked_mul(32)
        .and_then(|n| n.checked_add(64))
        .and_then(|n| n.checked_add(data.tile.label_pool.len()))
        .ok_or_else(|| exhausted("tile encoding size overflow"))?;
    let json_header = FrameHeader {
        kind: FrameKind::Json,
        request_id: id,
        payload_bytes: json_len,
    }
    .encode(&s.limits)?;
    let tile_header = FrameHeader {
        kind: FrameKind::Tile,
        request_id: id,
        payload_bytes: tile_len,
    }
    .encode(&s.limits)?;
    let len = json_len
        .checked_add(tile_len)
        .and_then(|n| n.checked_add(2 * HEADER_BYTES))
        .ok_or_else(|| exhausted("tile response size overflow"))?;
    let mut out = admitted(s, c, id, len, false)?;
    let scratch = tile_scratch(
        data.tile.records.len(),
        data.tile.label_pool.len(),
        tile_len,
    )?;
    let _scratch = s.catalog.budget().reserve(scratch)?;
    let binary = encode_tile_checked(&data.tile, &s.limits, || work.check())?;
    work.check()?;
    out.bytes[..HEADER_BYTES].copy_from_slice(&json_header);
    let end = HEADER_BYTES + json_len;
    serde_json::to_writer(
        CheckedWriter {
            buffer: &mut out.bytes[HEADER_BYTES..end],
            work,
        },
        &envelope,
    )
    .map_err(|_| encoding_error(work))?;
    out.bytes[end..end + HEADER_BYTES].copy_from_slice(&tile_header);
    out.bytes[end + HEADER_BYTES..].copy_from_slice(&binary);
    work.check()?;
    Ok(out)
}

pub(super) fn tile_scratch(
    records: usize,
    pool: usize,
    encoded: usize,
) -> Result<usize, ViewError> {
    // Pinned RawVec growth doubles capacity. During realloc, old plus new is
    // below three times the final record count (small-vector minima need slack).
    // At most pool/2 label offsets exist, each usize is at most eight bytes on
    // audited targets: overlapping capacities cost <=12*pool, plus copied pool.
    // The exact encoded tile is live throughout. The extra 256 covers the small
    // initial Vec capacity minima. This counts overlap even for in-place growth.
    records
        .checked_mul(3 * std::mem::size_of::<TileRecord>())
        .and_then(|n| n.checked_add(pool.checked_mul(13)?))
        .and_then(|n| n.checked_add(encoded))
        .and_then(|n| n.checked_add(256))
        .ok_or_else(|| exhausted("tile encoder scratch overflow"))
}

/// The sole prepaid delivery buffer, transferred intact from admission to socket output.
pub(crate) struct CommandBuffer {
    output: Output,
    limits: Limits,
}

pub(super) fn command_buffer(
    s: &Shared,
    c: &Connection,
    id: u64,
) -> Result<CommandBuffer, ViewError> {
    let control = output::control_bytes(&s.limits, s.config.cancel_requests)?;
    let normal = usize::try_from(s.limits.output_bytes_per_client)
        .map_err(|_| exhausted("command output cap exceeds platform"))?
        .checked_sub(control)
        .ok_or_else(|| exhausted("command output cap underflow"))?;
    let payload = usize::try_from(s.limits.json_bytes.min(s.limits.frame_bytes))
        .map_err(|_| exhausted("command JSON cap exceeds platform"))?
        .min(
            normal
                .checked_sub(HEADER_BYTES)
                .ok_or_else(|| exhausted("command receipt cannot fit"))?,
        );
    let output = admitted(s, c, id, HEADER_BYTES + payload, false)?;
    Ok(CommandBuffer {
        output,
        limits: s.limits.clone(),
    })
}
impl CommandBuffer {
    pub(crate) fn encode_error(mut self, error: &ViewError) -> Output {
        let id = self.output.id;
        let mut buffer = &mut self.output.bytes[HEADER_BYTES..];
        let capacity = buffer.len();
        let encoded = serde_json::to_writer(
            &mut buffer,
            &Failure {
                jsonrpc: "2.0",
                id: Some(id.to_string()),
                error: ErrorBody {
                    code: error.kind.code(),
                    message: &error.message,
                    data: error,
                },
            },
        );
        assert!(
            encoded.is_ok(),
            "fixed action authority error fits prepaid terminal"
        );
        let length = capacity - buffer.len();
        let header = FrameHeader {
            kind: FrameKind::Json,
            request_id: id,
            payload_bytes: length,
        }
        .encode(&self.limits);
        if let Ok(header) = header {
            self.output.bytes[..HEADER_BYTES].copy_from_slice(&header);
        }
        self.output.bytes.truncate(HEADER_BYTES + length);
        self.output
    }
    pub(crate) fn encode(mut self, mut response: sc_view::response::CommandResponse) -> Output {
        let id = self.output.id;
        let len = encode_terminal(
            &mut self.output.bytes[HEADER_BYTES..],
            id,
            &mut response,
            |buffer, response| {
                serde_json::to_writer(
                    buffer,
                    &Success {
                        jsonrpc: "2.0",
                        id: id.to_string(),
                        result: response,
                    },
                )
            },
        );
        let header = FrameHeader {
            kind: FrameKind::Json,
            request_id: id,
            payload_bytes: len,
        }
        .encode(&self.limits);
        if let Ok(header) = header {
            self.output.bytes[..HEADER_BYTES].copy_from_slice(&header);
        }
        self.output.bytes.truncate(HEADER_BYTES + len);
        self.output
    }
}

// The concrete report contains only JSON values, typed diagnostics and scalar identities.
// A generic serializer seam also exercises the non-I/O fallback without runtime fault knobs.
#[allow(
    clippy::mut_mut,
    reason = "the slice writer advances a cursor while its caller retains the prepaid backing"
)]
fn encode_terminal(
    backing: &mut [u8],
    id: u64,
    response: &mut sc_view::response::CommandResponse,
    encode: impl FnOnce(&mut &mut [u8], &sc_view::response::CommandResponse) -> serde_json::Result<()>,
) -> usize {
    let available = backing.len();
    let mut buffer = &mut *backing;
    if let Err(error) = encode(&mut buffer, response) {
        response.report = sc_view::response::CommandReportAvailability::Unavailable {
            reason: if error.is_io() {
                sc_view::response::ReportUnavailable::ResourceExhausted
            } else {
                sc_view::response::ReportUnavailable::EncodingFailed
            },
        };
        let mut buffer = backing;
        let encoded = serde_json::to_writer(
            &mut buffer,
            &Success {
                jsonrpc: "2.0",
                id: id.to_string(),
                result: response,
            },
        );
        debug_assert!(encoded.is_ok(), "validated fixed command receipt must fit");
        available - buffer.len()
    } else {
        available - buffer.len()
    }
}

pub(crate) fn command_receipt_bytes() -> Result<usize, ViewError> {
    use sc_view::response::{
        CommandOutcome, CommandRecovery, CommandReportAvailability, CommandResponse,
        PublicationStatus, Readiness, ReportUnavailable,
    };
    let key = sc_view::ViewKey {
        session: sc_view::SessionId([255; 16]),
        design: u64::MAX,
        generation: u32::MAX,
        epoch: u64::MAX,
        revision: 0,
    };
    let mut largest = 0;
    for key in [None, Some(key)] {
        for outcome in [CommandOutcome::Accepted, CommandOutcome::Rejected] {
            for recovery in [
                CommandRecovery::NotNeeded,
                CommandRecovery::Restored,
                CommandRecovery::Failed,
            ] {
                for readiness in [
                    Readiness::Ready,
                    Readiness::RecoveryBaselinePending,
                    Readiness::InvalidCurrent,
                    Readiness::Unavailable,
                    Readiness::Ended,
                ] {
                    for publication in [
                        PublicationStatus::Detached,
                        PublicationStatus::Queued,
                        PublicationStatus::HandoffFull,
                        PublicationStatus::ResourceExhausted,
                        PublicationStatus::BaselineTooLarge,
                        PublicationStatus::AccountingUnavailable,
                        PublicationStatus::MetadataRefused,
                        PublicationStatus::Closed,
                        PublicationStatus::Ineligible,
                        PublicationStatus::Ended,
                    ] {
                        for reason in [
                            ReportUnavailable::ResourceExhausted,
                            ReportUnavailable::EncodingFailed,
                        ] {
                            let value = CommandResponse {
                                key,
                                command_state: (key).map(|view| sc_view::CommandStateKey {
                                    view,
                                    revision: u64::MAX,
                                }),
                                outcome,
                                recovery,
                                readiness,
                                publication,
                                report: CommandReportAvailability::Unavailable { reason },
                            };
                            let mut counter = Counter {
                                len: 0,
                                max: usize::MAX,
                                work: Work {
                                    job: None,
                                    deadline: None,
                                },
                            };
                            serde_json::to_writer(
                                &mut counter,
                                &Success {
                                    jsonrpc: "2.0",
                                    id: u64::MAX.to_string(),
                                    result: &value,
                                },
                            )
                            .map_err(|_| exhausted("cannot size command receipt"))?;
                            largest = largest.max(counter.len);
                        }
                    }
                }
            }
        }
    }
    Ok(largest)
}

pub(crate) fn validate_command_limits(
    limits: &Limits,
    cancel_requests: usize,
) -> Result<(), ViewError> {
    let receipt = command_receipt_bytes()?;
    let control = output::control_bytes(limits, cancel_requests)? as u64;
    if receipt as u64 > limits.json_bytes.min(limits.frame_bytes)
        || (receipt + HEADER_BYTES) as u64 > limits.output_bytes_per_client.saturating_sub(control)
    {
        return Err(error(
            ErrorKind::InvalidParams,
            &format!(
                "command terminal receipt requires {receipt} JSON bytes and {} output bytes after control allowance",
                receipt + HEADER_BYTES
            ),
        ));
    }
    Ok(())
}

pub(crate) fn descriptor_lengths<T: Serialize>(
    value: &T,
    max: usize,
) -> Result<(usize, usize), ViewError> {
    let work = Work {
        job: None,
        deadline: None,
    };
    let mut result = Counter { len: 0, max, work };
    serde_json::to_writer(&mut result, value)
        .map_err(|_| exhausted("registry descriptor exceeds JSON limit"))?;
    let mut complete = Counter { len: 0, max, work };
    serde_json::to_writer(
        &mut complete,
        &Success {
            jsonrpc: "2.0",
            id: u64::MAX.to_string(),
            result: value,
        },
    )
    .map_err(|_| exhausted("registry descriptor envelope exceeds JSON limit"))?;
    Ok((result.len, complete.len))
}

#[cfg(test)]
mod command_receipt_tests {
    use super::*;
    #[test]
    fn serializer_failure_keeps_truthful_terminal_fields_in_the_same_backing() {
        use sc_view::response::*;
        struct Fails;
        impl Serialize for Fails {
            fn serialize<S: serde::Serializer>(&self, _: S) -> Result<S::Ok, S::Error> {
                Err(serde::ser::Error::custom(
                    "injected report serializer failure",
                ))
            }
        }
        let mut response = CommandResponse {
            key: Some(sc_view::ViewKey {
                session: sc_view::SessionId([3; 16]),
                design: 1,
                generation: 0,
                epoch: 2,
                revision: 0,
            }),
            command_state: (Some(sc_view::ViewKey {
                session: sc_view::SessionId([3; 16]),
                design: 1,
                generation: 0,
                epoch: 2,
                revision: 0,
            }))
            .map(|view| sc_view::CommandStateKey {
                view,
                revision: u64::MAX,
            }),
            outcome: CommandOutcome::Accepted,
            recovery: CommandRecovery::Restored,
            readiness: Readiness::RecoveryBaselinePending,
            publication: PublicationStatus::HandoffFull,
            report: CommandReportAvailability::Unavailable {
                reason: ReportUnavailable::ResourceExhausted,
            },
        };
        let expected = serde_json::to_value(&response).unwrap();
        let mut backing = vec![0; command_receipt_bytes().unwrap()];
        let pointer = backing.as_ptr();
        let len = encode_terminal(&mut backing, 7, &mut response, |buffer, _| {
            serde_json::to_writer(buffer, &Fails)
        });
        assert_eq!(pointer, backing.as_ptr());
        let result: serde_json::Value = serde_json::from_slice(&backing[..len]).unwrap();
        assert_eq!(result["id"], "7");
        for field in [
            "key",
            "command_state",
            "outcome",
            "recovery",
            "readiness",
            "publication",
        ] {
            assert_eq!(result["result"][field], expected[field], "{field}");
        }
        assert_eq!(
            result["result"]["report"],
            serde_json::json!({"availability":"unavailable","reason":"encoding_failed"})
        );
    }
    #[test]
    fn finite_terminal_receipts_have_a_production_counted_bound() {
        let bytes = command_receipt_bytes().unwrap();
        assert!(bytes > 300);
        assert!(bytes < 1024);
        let mut limits = Limits {
            json_bytes: bytes as u64,
            frame_bytes: bytes as u64,
            ..Limits::default()
        };
        let control = output::control_bytes(&limits, 1).unwrap();
        limits.output_bytes_per_client = (bytes + HEADER_BYTES + control) as u64;
        validate_command_limits(&limits, 1).unwrap();
        limits.output_bytes_per_client -= 1;
        let error = validate_command_limits(&limits, 1).unwrap_err();
        assert_eq!(error.kind, ErrorKind::InvalidParams);
        assert!(
            error
                .message
                .contains(&format!("requires {bytes} JSON bytes"))
        );
        limits.output_bytes_per_client += 1;
        limits.json_bytes -= 1;
        assert_eq!(
            validate_command_limits(&limits, 1).unwrap_err().kind,
            ErrorKind::InvalidParams
        );
        for kind in [
            ErrorKind::StaleCommandState,
            ErrorKind::StaleView,
            ErrorKind::Unavailable,
            ErrorKind::ReadOnly,
            ErrorKind::ResourceExhausted,
        ] {
            let error = super::error(kind, crate::command_session::ACTION_STALE_MESSAGE);
            let mut backing = vec![0; bytes];
            let mut output = &mut backing[..];
            serde_json::to_writer(
                &mut output,
                &Failure {
                    jsonrpc: "2.0",
                    id: Some(u64::MAX.to_string()),
                    error: ErrorBody {
                        code: error.kind.code(),
                        message: &error.message,
                        data: &error,
                    },
                },
            )
            .unwrap();
            assert!(output.len() < bytes);
        }
        eprintln!(
            "command terminal maximum JSON bytes={bytes}, frame bytes={}",
            bytes + HEADER_BYTES
        );
    }
}

#[cfg(test)]
mod property_output_tests {
    use super::*;
    #[test]
    #[allow(
        clippy::too_many_lines,
        reason = "one production encoder/decoder fixture checks exact and one-byte-short output ownership"
    )]
    fn complete_property_geometry_output_is_counted_before_admission_and_round_trips() {
        use crate::view::{SystemClock, ViewCatalog, ViewConfig};
        use sc_view::{
            LeaseId, ObjectId, ObjectKind, RequestId, SessionId, ViewKey,
            client::{ResponseDecoder, ViewReply},
            request::{PropertiesQuery, Request},
            response::{ObjectGeometry, PropertyPage, QueryResult},
        };
        use std::time::Duration;
        let limits = Limits::default();
        let (catalog, _publisher) = ViewCatalog::new(
            &limits,
            ViewConfig {
                handoff_slots: 2,
                anchors: 4,
                poll_interval: Duration::from_millis(1),
            },
            Arc::new(SystemClock::default()),
        )
        .unwrap();
        let server = super::super::ReadOnlyServer::new(
            Arc::new(catalog),
            SessionId([3; 16]),
            limits.clone(),
            super::super::ServerConfig {
                poll_interval: Duration::from_millis(1),
                cancel_requests: 1,
            },
        )
        .unwrap();
        let shared = &server.shared;
        let target = Context {
            budget: output::Budget::new(shared).unwrap(),
            control: false,
            deadline: None,
        };
        let key = ViewKey {
            session: SessionId([3; 16]),
            design: 1,
            generation: 0,
            epoch: 1,
            revision: 0,
        };
        let object = ObjectId {
            kind: ObjectKind::Instance,
            raw: 0,
        };
        let page = QueryResult {
            key,
            data: PropertyPage {
                object,
                geometry: ObjectGeometry::Available {
                    bounds: [-50, 20, 90, 70],
                },
                properties: vec![],
            },
            truncated: false,
            next: None,
        };
        let encoded = success(shared, &target, 2, &page, None).unwrap();
        let total = encoded.bytes.len();
        let mut decoder = ResponseDecoder::new(limits.clone()).unwrap();
        decoder
            .expect(
                RequestId(2),
                &Request::PropertiesQuery(PropertiesQuery {
                    lease: LeaseId(1),
                    key,
                    object,
                    limit: 1,
                    cursor: None,
                }),
            )
            .unwrap();
        let ViewReply::Properties(reply) = decoder
            .feed(&encoded.bytes)
            .unwrap()
            .pop()
            .unwrap()
            .1
            .unwrap()
        else {
            panic!("wrong output family");
        };
        assert_eq!(*reply, page);
        drop(encoded);
        let available = shared.catalog.budget().available_bytes();
        let normal = usize::try_from(limits.output_bytes_per_client).unwrap()
            - output::control_bytes(&limits, 1).unwrap();
        let held = target
            .budget
            .claim(shared, normal - total + 1, false)
            .unwrap();
        let before = shared.catalog.budget().available_bytes();
        let error = success(shared, &target, 2, &page, None)
            .err()
            .expect("one-byte-short output admitted a property response");
        assert_eq!(error.kind, ErrorKind::ResourceExhausted);
        assert_eq!(error.message, "per-client output byte limit reached");
        assert_eq!(shared.catalog.budget().available_bytes(), before);
        drop(held);
        assert_eq!(shared.catalog.budget().available_bytes(), available);
        let held = target.budget.claim(shared, normal - total, false).unwrap();
        let exact = success(shared, &target, 2, &page, None).unwrap();
        assert_eq!(exact.bytes.len(), total);
        drop(exact);
        drop(held);
        assert_eq!(shared.catalog.budget().available_bytes(), available);
        eprintln!(
            "complete property output frame={total} JSON={}",
            total - HEADER_BYTES
        );
        drop(target);
        server.join().unwrap();
    }
}

#[cfg(test)]
mod history_output_tests {
    use super::*;
    #[test]
    #[allow(
        clippy::too_many_lines,
        reason = "complete production output admission and client decoding share one fixture"
    )]
    fn complete_history_output_refuses_one_byte_short_and_round_trips() {
        use crate::view::{SystemClock, ViewCatalog, ViewConfig};
        use sc_view::{
            LeaseId, RequestId, SessionId, ViewKey,
            client::{ResponseDecoder, ViewReply},
            request::{Cursor, HistoryQuery, Request},
            response::{HistoryEntry, QueryResult},
        };
        use std::time::Duration;
        let limits = Limits::default();
        let (catalog, _publisher) = ViewCatalog::new(
            &limits,
            ViewConfig {
                handoff_slots: 2,
                anchors: 4,
                poll_interval: Duration::from_millis(1),
            },
            Arc::new(SystemClock::default()),
        )
        .unwrap();
        let server = super::super::ReadOnlyServer::new(
            Arc::new(catalog),
            SessionId([3; 16]),
            limits.clone(),
            super::super::ServerConfig {
                poll_interval: Duration::from_millis(1),
                cancel_requests: 1,
            },
        )
        .unwrap();
        let shared = &server.shared;
        let target = Context {
            budget: output::Budget::new(shared).unwrap(),
            control: false,
            deadline: None,
        };
        let key = ViewKey {
            session: SessionId([3; 16]),
            design: 1,
            generation: 0,
            epoch: 1,
            revision: 0,
        };
        let page = QueryResult {
            key,
            data: vec![HistoryEntry {
                label: format!("{}abcd", "\n\u{202e}é".repeat(682)),
                epoch: 0,
                applied: false,
            }],
            truncated: true,
            next: Some(Cursor("j".repeat(129))),
        };
        assert_eq!(page.data[0].label.len(), 4096);
        let encoded = success(shared, &target, 2, &page, None).unwrap();
        let total = encoded.bytes.len();
        let mut decoder = ResponseDecoder::new(limits.clone()).unwrap();
        decoder
            .expect(
                RequestId(2),
                &Request::HistoryQuery(HistoryQuery {
                    lease: LeaseId(1),
                    key,
                    limit: 1,
                    cursor: None,
                }),
            )
            .unwrap();
        let ViewReply::History(reply) = decoder
            .feed(&encoded.bytes)
            .unwrap()
            .pop()
            .unwrap()
            .1
            .unwrap()
        else {
            panic!("history family")
        };
        assert_eq!(*reply, page);
        drop(encoded);
        let available = shared.catalog.budget().available_bytes();
        let normal = usize::try_from(limits.output_bytes_per_client).unwrap()
            - output::control_bytes(&limits, 1).unwrap();
        let held = target
            .budget
            .claim(shared, normal - total + 1, false)
            .unwrap();
        let before = shared.catalog.budget().available_bytes();
        let error = success(shared, &target, 2, &page, None)
            .err()
            .expect("one byte short must refuse");
        assert_eq!(
            (error.kind, error.message.as_str()),
            (
                ErrorKind::ResourceExhausted,
                "per-client output byte limit reached"
            )
        );
        assert_eq!(shared.catalog.budget().available_bytes(), before);
        drop(held);
        assert_eq!(shared.catalog.budget().available_bytes(), available);
        let held = target.budget.claim(shared, normal - total, false).unwrap();
        let exact = success(shared, &target, 2, &page, None).unwrap();
        assert_eq!(exact.bytes.len(), total);
        drop(exact);
        drop(held);
        assert_eq!(shared.catalog.budget().available_bytes(), available);
        eprintln!(
            "history complete frame={total} JSON={}",
            total - HEADER_BYTES
        );
        drop(target);
        server.join().unwrap();
    }
}
