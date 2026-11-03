//! One admitted projection of the retained final Console terminal.
use sc_view::client::{CallerBuffer, CallerCredit, Client};
use sc_view::error::{ErrorKind, ViewError};
use serde::{
    Deserialize,
    de::{DeserializeSeed, Error as _, SeqAccess, Visitor},
};
use serde_json::value::RawValue;
use std::{alloc::Layout, fmt, ops::Range};

pub(crate) enum State {
    Pending,
    ReportUnavailable,
    Unavailable,
    Available(Projection),
}
pub(crate) struct Row {
    pub name: Range<usize>,
    pub step: Range<usize>,
    pub value: Range<usize>,
    pub seq: u32,
    pub iter: Option<u32>,
}
pub(crate) struct Projection {
    pub rows: Vec<Row>,
    arena: CallerBuffer,
    pub total: usize,
    // Rust destroys fields in declaration order: backing before refund.
    _rows_credit: CallerCredit,
}
impl Projection {
    pub fn view<'a>(&'a self, raw: &'a str) -> Table<'a> {
        Table {
            rows: &self.rows,
            arena: self.arena.as_slice(),
            raw,
            total: self.total,
        }
    }
    fn new(client: &Client, raw: &str) -> Result<Self, ViewError> {
        let unavailable = || {
            ViewError::new(
                ErrorKind::ResourceExhausted,
                "metrics projection unavailable",
            )
        };
        let limit = usize::try_from(client.negotiated_limits()?.page_client_request)
            .map_err(|_| unavailable())?;
        let layout = Layout::array::<Row>(limit).map_err(|_| unavailable())?;
        // Admit every named owner before its allocation. Parser errors and
        // deserializers are destroyed inside parse, before this credit drops.
        let scratch = scratch_bytes(raw.len())
            .and_then(|n| u64::try_from(n).ok())
            .ok_or_else(unavailable)?;
        let _scratch = client.begin_foreground_local_work(scratch)?;
        let rows_credit = client.reserve_foreground_resident_bytes(
            u64::try_from(layout.size()).map_err(|_| unavailable())?,
        )?;
        let mut arena = client.reserve_foreground_resident_buffer(raw.len())?;
        let mut rows = Vec::new();
        rows.try_reserve_exact(limit).map_err(|_| unavailable())?;
        if rows.capacity() != limit {
            return Err(unavailable());
        }
        let total = parse(raw, arena.as_mut_slice(), &mut rows).map_err(|_| unavailable())?;
        Ok(Self {
            rows,
            arena,
            total,
            _rows_credit: rows_credit,
        })
    }
}
pub(crate) struct Table<'a> {
    pub rows: &'a [Row],
    pub arena: &'a [u8],
    pub raw: &'a str,
    pub total: usize,
}
impl<'a> Table<'a> {
    pub fn text(&self, range: Range<usize>) -> &'a str {
        std::str::from_utf8(&self.arena[range]).unwrap_or("")
    }
}
impl State {
    pub fn project(&mut self, client: &Client, raw: Option<&str>) {
        if !matches!(self, Self::Pending) {
            return;
        }
        let Some(raw) = raw else {
            *self = Self::ReportUnavailable;
            return;
        };
        match Projection::new(client, raw) {
            Ok(projection) => *self = Self::Available(projection),
            Err(error) if error.kind == ErrorKind::Busy => {}
            Err(_) => *self = Self::Unavailable,
        }
    }
}

// serde_json 1.0.154: outer RawValue skipping and the row decoder each keep
// scratch <=2P, with growth old+new <=3P. Unknown-field Display text Q<=P+128
// grows/shrinks with <=3Q overlap after scratch settles: 2P+2P+3Q<=7P+384.
// Two u8 growth floors (8 each) and one ErrorImpl (40) give fixed 440.
// Text decoding runs after the row decoder drops; values never enter Debug
// formatting. This is requested JSON backing, not egui/GPU/allocator/RSS.
pub(crate) fn scratch_bytes(bytes: usize) -> Option<usize> {
    bytes.checked_mul(7)?.checked_add(3 * 128 + 2 * 8 + 40)
}
pub(crate) fn max_projection_peak(limits: &sc_view::limits::Limits) -> Option<u64> {
    let payload = usize::try_from(limits.json_bytes).ok()?;
    let rows = Layout::array::<Row>(usize::try_from(limits.page_client_request).ok()?)
        .ok()?
        .size();
    u64::try_from(
        scratch_bytes(payload)?
            .checked_add(rows)?
            .checked_add(payload)?,
    )
    .ok()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Fields<'a> {
    #[serde(borrow)]
    step: &'a RawValue,
    #[serde(borrow)]
    seq: &'a RawValue,
    #[serde(borrow)]
    iter: &'a RawValue,
    #[serde(borrow)]
    name: &'a RawValue,
    #[serde(borrow)]
    value: &'a RawValue,
}
fn invalid() -> serde_json::Error {
    serde_json::Error::custom("invalid metric row")
}
fn count(raw: &str) -> Result<u32, serde_json::Error> {
    if !matches!(raw.as_bytes().first(), Some(b'0'..=b'9')) {
        return Err(invalid());
    }
    serde_json::from_str(raw)
}
struct TextSeed<'a> {
    arena: &'a mut [u8],
    used: &'a mut usize,
    retain: bool,
}
impl<'de> DeserializeSeed<'de> for TextSeed<'_> {
    type Value = Range<usize>;
    fn deserialize<D: serde::Deserializer<'de>>(self, d: D) -> Result<Self::Value, D::Error> {
        d.deserialize_str(self)
    }
}
impl Visitor<'_> for TextSeed<'_> {
    type Value = Range<usize>;
    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("metric text")
    }
    fn visit_str<E: serde::de::Error>(self, text: &str) -> Result<Self::Value, E> {
        if !self.retain {
            return Ok(0..0);
        }
        let start = *self.used;
        let end = start
            .checked_add(text.len())
            .filter(|end| *end <= self.arena.len())
            .ok_or_else(|| E::custom("metric arena exhausted"))?;
        self.arena[start..end].copy_from_slice(text.as_bytes());
        *self.used = end;
        Ok(start..end)
    }
}
fn text(
    raw: &str,
    arena: &mut [u8],
    used: &mut usize,
    retain: bool,
) -> Result<Range<usize>, serde_json::Error> {
    // Reject other types before serde can format arbitrary supplied values.
    if !raw.starts_with('"') {
        return Err(invalid());
    }
    let mut d = serde_json::Deserializer::from_str(raw);
    let range = TextSeed {
        arena,
        used,
        retain,
    }
    .deserialize(&mut d)?;
    d.end()?;
    Ok(range)
}
fn row(
    raw: &str,
    source: &str,
    arena: &mut [u8],
    used: &mut usize,
    retain: bool,
) -> Result<Row, serde_json::Error> {
    if !raw.starts_with('{') {
        return Err(invalid());
    }
    // from_str drops its scratch before decoding either text field.
    let fields: Fields<'_> = serde_json::from_str(raw)?;
    let seq = count(fields.seq.get())?;
    let iter = if fields.iter.get() == "null" {
        None
    } else {
        Some(count(fields.iter.get())?)
    };
    let token = fields.value.get();
    if !matches!(token.as_bytes().first(), Some(b'-' | b'0'..=b'9')) {
        return Err(invalid());
    }
    let value: f64 = serde_json::from_str(token)?;
    if !value.is_finite() || value == 0.0 && value.is_sign_negative() {
        return Err(invalid());
    }
    let start = (token.as_ptr() as usize)
        .checked_sub(source.as_ptr() as usize)
        .ok_or_else(invalid)?;
    let end = start
        .checked_add(token.len())
        .filter(|end| *end <= source.len())
        .ok_or_else(invalid)?;
    Ok(Row {
        name: text(fields.name.get(), arena, used, retain)?,
        step: text(fields.step.get(), arena, used, retain)?,
        value: start..end,
        seq,
        iter,
    })
}
struct Rows<'a> {
    source: &'a str,
    arena: &'a mut [u8],
    retained: &'a mut Vec<Row>,
}
impl<'de> Visitor<'de> for Rows<'_> {
    type Value = usize;
    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("metric array")
    }
    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<usize, A::Error> {
        let mut total = 0usize;
        let mut used = 0;
        while let Some(raw) = seq.next_element::<&RawValue>()? {
            let retain = self.retained.len() < self.retained.capacity();
            let projected = match row(raw.get(), self.source, self.arena, &mut used, retain) {
                Ok(row) => row,
                Err(error) => {
                    drop(error);
                    return Err(A::Error::custom("invalid metric row"));
                }
            };
            if retain {
                self.retained.push(projected);
            }
            total = total
                .checked_add(1)
                .ok_or_else(|| A::Error::custom("metric count overflow"))?;
        }
        Ok(total)
    }
}
fn parse(raw: &str, arena: &mut [u8], rows: &mut Vec<Row>) -> Result<usize, serde_json::Error> {
    if !raw.trim_start().starts_with('[') {
        return Err(invalid());
    }
    let mut d = serde_json::Deserializer::from_str(raw);
    let total = serde::Deserializer::deserialize_seq(
        &mut d,
        Rows {
            source: raw,
            arena,
            retained: rows,
        },
    )?;
    d.end()?;
    Ok(total)
}

#[cfg(test)]
pub(crate) mod tests;
