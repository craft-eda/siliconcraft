//! Bounded instance properties for an exact published view.

use super::{PublishedView, ViewBudget, ViewCatalog, ViewReservation};
use sc_core::geom::Orient;
use sc_db::{MasterRef, PlaceStatus};
use sc_kernel::Job;
use sc_view::{
    ObjectKind, Validate,
    error::{ErrorKind, ViewError},
    limits::Limits,
    request::{Cursor, PropertiesQuery},
    response::{
        Property, PropertyMaster, PropertyOrientation, PropertyPage, PropertyStatus, QueryResult,
    },
};
use std::{fmt, ops::Deref};

/// A result that holds its allocation credit for its lifetime.
pub struct ViewOutput<T> {
    pub(super) data: T,
    pub(super) _credit: ViewReservation,
}
impl<T> Deref for ViewOutput<T> {
    type Target = T;
    fn deref(&self) -> &T {
        &self.data
    }
}
impl<T: fmt::Debug> fmt::Debug for ViewOutput<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.data.fmt(f)
    }
}
fn err(kind: ErrorKind, msg: &'static str) -> ViewError {
    ViewError::new(kind, msg)
}
fn hex(buf: &mut [u8], mut value: u64) {
    for b in buf.iter_mut().rev() {
        *b = b"0123456789abcdef"[(value & 15) as usize];
        value >>= 4;
    }
}
fn token(query: &PropertiesQuery) -> [u8; 122] {
    let mut out = [0; 122];
    for (pair, byte) in out[..32]
        .as_chunks_mut::<2>()
        .0
        .iter_mut()
        .zip(query.key.session.0)
    {
        hex(pair, u64::from(byte));
    }
    hex(&mut out[32..48], query.key.design);
    hex(&mut out[48..56], u64::from(query.key.generation));
    hex(&mut out[56..72], query.key.epoch);
    hex(&mut out[72..88], query.key.revision);
    hex(&mut out[88..90], u64::from(query.object.kind.tag()));
    hex(&mut out[90..98], u64::from(query.object.raw));
    hex(&mut out[98..106], u64::from(query.limit));
    hex(&mut out[106..122], query.lease.0);
    out
}
fn owned(text: &str) -> Result<String, ViewError> {
    let mut result = String::new();
    result.try_reserve_exact(text.len()).map_err(|_| {
        err(
            ErrorKind::ResourceExhausted,
            "cannot allocate property string",
        )
    })?;
    result.push_str(text);
    Ok(result)
}

fn cursor_offset(q: &PropertiesQuery, binding: &[u8; 122]) -> Result<usize, ViewError> {
    let Some(cursor) = &q.cursor else {
        return Ok(0);
    };
    let bytes = cursor.0.as_bytes();
    if bytes.len() != 124
        || bytes[..122] != *binding
        || bytes[122] != b'0'
        || !(b'1'..=b'4').contains(&bytes[123])
    {
        return Err(err(
            ErrorKind::InvalidParams,
            "cursor does not match query and view key",
        ));
    }
    Ok(usize::from(bytes[123] - b'0'))
}

fn master<'a>(d: &'a sc_db::Design, id: u32, job: &Job) -> Result<(&'a str, u32, bool), ViewError> {
    match *d.insts.master.get(id) {
        MasterRef::Module(m) => {
            if m.raw() >= d.modules.len() || !*d.modules.alive.get(m.raw()) {
                return Err(err(
                    ErrorKind::Unavailable,
                    "instance master module unavailable",
                ));
            }
            Ok((
                &**d.names.get(d.modules.name.get(m.raw()).raw()),
                m.raw(),
                false,
            ))
        }
        MasterRef::LibCell(m) => {
            let libs = d
                .libs
                .as_ref()
                .ok_or_else(|| err(ErrorKind::Unavailable, "instance library unavailable"))?;
            let mut rest = m.raw() as usize;
            for lib in &libs.libs {
                charge(job)?;
                if rest < lib.library.masters.len() {
                    return Ok((lib.library.masters[rest].name.as_str(), m.raw(), true));
                }
                rest -= lib.library.masters.len();
            }
            Err(err(ErrorKind::Unavailable, "instance master unavailable"))
        }
    }
}

fn charge(job: &Job) -> Result<(), ViewError> {
    job.charge(1).map_err(|_| {
        if job.is_cancelled() {
            err(ErrorKind::Cancelled, "view query cancelled")
        } else {
            err(ErrorKind::ResourceExhausted, "view query work exhausted")
        }
    })
}

fn next_cursor(binding: &[u8; 122], end: usize, limits: &Limits) -> Result<Cursor, ViewError> {
    if limits.string_bytes < 124 {
        return Err(err(
            ErrorKind::ResourceExhausted,
            "cursor exceeds string limit",
        ));
    }
    let end = u8::try_from(end).map_err(|_| err(ErrorKind::Internal, "cursor offset overflow"))?;
    let mut c = String::new();
    c.try_reserve_exact(124)
        .map_err(|_| err(ErrorKind::ResourceExhausted, "cannot allocate cursor"))?;
    c.push_str(
        std::str::from_utf8(binding)
            .map_err(|_| err(ErrorKind::Internal, "cursor encoding failed"))?,
    );
    c.push('0');
    c.push(char::from(b'0' + end));
    Ok(Cursor(c))
}

fn output_bytes(
    name: &str,
    master_name: &str,
    count: usize,
    limits: &Limits,
) -> Result<usize, ViewError> {
    // JSON may escape each input byte to six bytes. Include retained strings
    // and a fixed bound for the remaining envelope and cursor.
    let strings = name
        .len()
        .checked_add(master_name.len())
        .and_then(|n| n.checked_mul(7))
        .and_then(|n| n.checked_add(2048))
        .ok_or_else(|| err(ErrorKind::ResourceExhausted, "property size overflow"))?;
    if strings as u64
        > limits
            .json_bytes
            .min(limits.output_bytes_per_client)
            .min(limits.frame_bytes)
    {
        return Err(err(
            ErrorKind::ResourceExhausted,
            "property response exceeds byte limit",
        ));
    }
    std::mem::size_of::<Property>()
        .checked_mul(count)
        .and_then(|n| n.checked_add(std::mem::size_of::<QueryResult<PropertyPage>>()))
        .and_then(|n| n.checked_add(strings))
        .ok_or_else(|| err(ErrorKind::ResourceExhausted, "property size overflow"))
}

fn orientation(value: Orient) -> PropertyOrientation {
    match value {
        Orient::N => PropertyOrientation::N,
        Orient::S => PropertyOrientation::S,
        Orient::E => PropertyOrientation::E,
        Orient::W => PropertyOrientation::W,
        Orient::FN => PropertyOrientation::Fn,
        Orient::FS => PropertyOrientation::Fs,
        Orient::FE => PropertyOrientation::Fe,
        Orient::FW => PropertyOrientation::Fw,
    }
}

/// Query a page of real instance properties.
///
/// # Errors
/// Rejects expired leases, stale keys, invalid cursors or objects, cancellation,
/// and exhausted credit.
pub fn query(
    catalog: &ViewCatalog,
    q: &PropertiesQuery,
    limits: &Limits,
    job: &Job,
) -> Result<ViewOutput<QueryResult<PropertyPage>>, ViewError> {
    let view = catalog.get(q.lease, q.key)?;
    project(&view, q, limits, &catalog.budget(), job)
}

fn project(
    view: &PublishedView,
    q: &PropertiesQuery,
    limits: &Limits,
    budget: &ViewBudget,
    job: &Job,
) -> Result<ViewOutput<QueryResult<PropertyPage>>, ViewError> {
    if q.key != view.key() {
        return Err(err(ErrorKind::StaleView, "view key does not match query"));
    }
    if !view.matches_budget(budget) {
        return Err(err(
            ErrorKind::InvalidParams,
            "view budget does not match publication",
        ));
    }
    q.validate(limits)?;
    charge(job)?;
    let binding = token(q);
    let start = cursor_offset(q, &binding)?;
    if q.object.kind != ObjectKind::Instance {
        return Err(err(ErrorKind::InvalidParams, "object kind is not instance"));
    }
    let d = &view.snapshot().design;
    let id = q.object.raw;
    if id >= d.insts.len() || !*d.insts.alive.get(id) {
        return Err(err(
            ErrorKind::InvalidParams,
            "instance is invalid or deleted",
        ));
    }
    let name: &str = d.names.get(d.insts.name.get(id).raw());
    let (master_name, master_raw, library) = master(d, id, job)?;
    let geometry = super::selection::geometry(d, q.object, job)?;
    if name.len() as u64 > limits.string_bytes || master_name.len() as u64 > limits.string_bytes {
        return Err(err(
            ErrorKind::ResourceExhausted,
            "property string exceeds limit",
        ));
    }
    let status = *d.insts.status.get(id);
    let count = if status == PlaceStatus::Unplaced {
        3
    } else {
        5
    };
    if start >= count {
        return Err(err(
            ErrorKind::InvalidParams,
            "cursor offset exceeds properties",
        ));
    }
    let end = start.saturating_add(q.limit as usize).min(count);
    let bytes = output_bytes(name, master_name, end - start, limits)?;
    let credit = budget.reserve(bytes)?;
    let mut data = Vec::new();
    data.try_reserve_exact(end - start)
        .map_err(|_| err(ErrorKind::ResourceExhausted, "cannot allocate properties"))?;
    for i in start..end {
        let p = match i {
            0 => Property::Name(owned(name)?),
            1 => Property::Master(if library {
                PropertyMaster::LibraryCell {
                    raw: master_raw,
                    name: owned(master_name)?,
                }
            } else {
                PropertyMaster::Module {
                    raw: master_raw,
                    name: owned(master_name)?,
                }
            }),
            2 if status != PlaceStatus::Unplaced => Property::Location {
                x: *d.insts.x.get(id),
                y: *d.insts.y.get(id),
            },
            3 if status != PlaceStatus::Unplaced => {
                Property::Orientation(orientation(*d.insts.orient.get(id)))
            }
            _ => Property::Status(match status {
                PlaceStatus::Unplaced => PropertyStatus::Unplaced,
                PlaceStatus::Placed => PropertyStatus::Placed,
                PlaceStatus::Fixed => PropertyStatus::Fixed,
            }),
        };
        data.push(p);
    }
    let next = if end < count {
        Some(next_cursor(&binding, end, limits)?)
    } else {
        None
    };
    Ok(ViewOutput {
        data: QueryResult {
            key: q.key,
            data: PropertyPage {
                object: q.object,
                geometry,
                properties: data,
            },
            truncated: end < count,
            next,
        },
        _credit: credit,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn missing_library_and_master_remain_property_lookup_errors() {
        let mut db = sc_db::Db::new();
        let mut tx = db.begin();
        let top = tx.add_module("top");
        let master_module = tx.add_module("master");
        let inst = tx
            .add_inst("inst", top, MasterRef::Module(master_module))
            .unwrap();
        let _ = tx.commit("fixture");
        let mut d = db.snapshot().design.clone();
        d.insts.master.set(
            inst.raw(),
            MasterRef::LibCell(sc_core::id::LibCellId::new(0)),
        );
        let error = master(&d, inst.raw(), &Job::new(None)).unwrap_err();
        assert_eq!(error.kind, ErrorKind::Unavailable);
        assert_eq!(error.message, "instance library unavailable");
        d.libs = Some(std::sync::Arc::new(sc_db::LibSet {
            corner: "missing".into(),
            libs: vec![],
        }));
        let error = master(&d, inst.raw(), &Job::new(None)).unwrap_err();
        assert_eq!(error.kind, ErrorKind::Unavailable);
        assert_eq!(error.message, "instance master unavailable");
        assert_eq!(
            super::super::selection::geometry(
                &d,
                sc_view::ObjectId {
                    kind: ObjectKind::Instance,
                    raw: inst.raw()
                },
                &Job::new(None)
            )
            .unwrap(),
            sc_view::response::ObjectGeometry::Unavailable {
                reason: sc_view::response::GeometryUnavailable::Unplaced
            }
        );
        d.insts.status.set(inst.raw(), PlaceStatus::Placed);
        assert_eq!(
            super::super::selection::geometry(
                &d,
                sc_view::ObjectId {
                    kind: ObjectKind::Instance,
                    raw: inst.raw()
                },
                &Job::new(None)
            )
            .unwrap(),
            sc_view::response::ObjectGeometry::Unavailable {
                reason: sc_view::response::GeometryUnavailable::MissingMaster
            }
        );
    }
}
