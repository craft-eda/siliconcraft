//! Count, admit, then encode directly into the final charged output buffer.
use super::{Connection, Output, Shared, error, exhausted, output};
use crate::view::TileOutput;
use sc_kernel::Job;
use sc_view::{
    error::{ErrorKind, ViewError},
    frame::{FrameHeader, FrameKind, HEADER_BYTES},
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
fn admitted(s: &Shared, c: &impl Target, id: u64, len: usize) -> Result<Output, ViewError> {
    let claim = c.budget().claim(s, len, c.control(id))?;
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
    let mut out = admitted(s, c, id, total)?;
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
    let mut out = admitted(s, c, id, len)?;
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
