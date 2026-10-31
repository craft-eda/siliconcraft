//! Shared mechanics for the two name/hierarchy projections, not a query registry.

pub(super) mod paths;

use super::{ViewBudget, ViewCatalog, properties::ViewOutput, scene};
use sc_core::id::NetId;
use sc_db::{Design, MasterRef, PlaceStatus};
use sc_kernel::Job;
use sc_view::{
    LeaseId, ObjectId, ObjectKind, Validate, ViewKey,
    error::{ErrorKind, ViewError},
    limits::Limits,
    request::{Cursor, HierarchyQuery, SearchQuery},
    response::{GeometryUnavailable, ObjectGeometry, ObjectPath, QueryResult, SelectionObject},
};
use std::mem::size_of;

#[derive(Clone, Copy)]
pub(super) enum Request<'a> {
    Hierarchy(&'a HierarchyQuery),
    Search(&'a SearchQuery),
}
impl<'a> Request<'a> {
    fn parts(self) -> (LeaseId, ViewKey, u32, Option<&'a Cursor>) {
        match self {
            Self::Hierarchy(q) => (q.lease, q.key, q.limit, q.cursor.as_ref()),
            Self::Search(q) => (q.lease, q.key, q.limit, q.cursor.as_ref()),
        }
    }
    fn text(self) -> &'a str {
        match self {
            Self::Hierarchy(_) => "",
            Self::Search(q) => &q.text,
        }
    }
    fn validate(self, limits: &Limits) -> Result<(), ViewError> {
        match self {
            Self::Hierarchy(q) => q.validate(limits),
            Self::Search(q) => q.validate(limits),
        }
    }
}

fn exhausted(message: &'static str) -> ViewError {
    ViewError::new(ErrorKind::ResourceExhausted, message)
}
fn invalid(message: &'static str) -> ViewError {
    ViewError::new(ErrorKind::InvalidParams, message)
}
pub(super) fn charge(job: &Job) -> Result<(), ViewError> {
    job.charge(1).map_err(|_| {
        if job.is_cancelled() {
            ViewError::new(ErrorKind::Cancelled, "view query cancelled")
        } else {
            exhausted("view query work exhausted")
        }
    })
}
pub(super) fn vector<T>(count: usize) -> Result<Vec<T>, ViewError> {
    let mut out = Vec::new();
    out.try_reserve_exact(count)
        .map_err(|_| exhausted("cannot allocate selection storage"))?;
    Ok(out)
}
fn string_limit(limits: &Limits) -> usize {
    limits.string_bytes.min(4096) as usize
}
fn append(out: &mut String, value: &str, job: &Job) -> Result<(), ViewError> {
    for ch in value.chars() {
        charge(job)?;
        out.push(ch);
    }
    Ok(())
}
pub(super) fn owned(value: &str, job: &Job) -> Result<String, ViewError> {
    let mut out = String::new();
    out.try_reserve_exact(value.len())
        .map_err(|_| exhausted("cannot allocate selection string"))?;
    append(&mut out, value, job)?;
    Ok(out)
}
pub(super) fn module_live(d: &Design, raw: u32) -> bool {
    raw < d.modules.len() && *d.modules.alive.get(raw)
}
pub(super) fn instance_live(d: &Design, raw: u32) -> bool {
    raw < d.insts.len() && *d.insts.alive.get(raw) && module_live(d, d.insts.parent.get(raw).raw())
}

#[derive(Clone, Copy)]
enum Scope {
    Root(u32),
    Children(Option<u32>),
    Search,
}
fn scope(d: &Design, request: Request<'_>) -> Result<Scope, ViewError> {
    let Request::Hierarchy(q) = request else {
        return Ok(Scope::Search);
    };
    let Some(parent) = q.parent else {
        return d
            .top
            .filter(|m| module_live(d, m.raw()))
            .map(|m| Scope::Root(m.raw()))
            .ok_or_else(|| ViewError::new(ErrorKind::Unavailable, "hierarchy top is unavailable"));
    };
    match parent.kind {
        ObjectKind::Module if module_live(d, parent.raw) => Ok(Scope::Children(Some(parent.raw))),
        ObjectKind::Instance if instance_live(d, parent.raw) => match *d
            .insts
            .master
            .get(parent.raw)
        {
            MasterRef::Module(m) if module_live(d, m.raw()) => Ok(Scope::Children(Some(m.raw()))),
            MasterRef::Module(_) => Err(invalid("parent instance master is invalid or deleted")),
            MasterRef::LibCell(_) => Ok(Scope::Children(None)),
        },
        _ => Err(invalid(
            "hierarchy parent kind, row or owner is invalid or deleted",
        )),
    }
}
fn count(d: &Design, scope: Scope) -> u64 {
    match scope {
        Scope::Root(_) => 1,
        Scope::Children(None) => 0,
        Scope::Children(Some(_)) => u64::from(d.insts.len()),
        Scope::Search => u64::from(d.insts.len()) + u64::from(d.nets.len()),
    }
}
fn candidate(d: &Design, scope: Scope, offset: u64) -> Option<ObjectId> {
    match scope {
        Scope::Root(raw) => Some(ObjectId {
            kind: ObjectKind::Module,
            raw,
        }),
        Scope::Children(Some(owner)) => {
            let raw = u32::try_from(offset).ok()?;
            (instance_live(d, raw) && d.insts.parent.get(raw).raw() == owner).then_some(ObjectId {
                kind: ObjectKind::Instance,
                raw,
            })
        }
        Scope::Children(None) => None,
        Scope::Search if offset < u64::from(d.insts.len()) => {
            let raw = u32::try_from(offset).ok()?;
            instance_live(d, raw).then_some(ObjectId {
                kind: ObjectKind::Instance,
                raw,
            })
        }
        Scope::Search => {
            let raw = u32::try_from(offset - u64::from(d.insts.len())).ok()?;
            (raw < d.nets.len()
                && *d.nets.alive.get(raw)
                && module_live(d, d.nets.parent.get(raw).raw()))
            .then_some(ObjectId {
                kind: ObjectKind::Net,
                raw,
            })
        }
    }
}
fn fields(d: &Design, object: ObjectId) -> (&str, u32, Option<i32>) {
    let raw = object.raw;
    match object.kind {
        ObjectKind::Instance => (
            d.names.get(d.insts.name.get(raw).raw()),
            d.insts.parent.get(raw).raw(),
            None,
        ),
        ObjectKind::Net => (
            d.names.get(d.nets.name.get(raw).raw()),
            d.nets.parent.get(raw).raw(),
            d.nets.bit_of(NetId::new(raw)),
        ),
        _ => (d.names.get(d.modules.name.get(raw).raw()), raw, None),
    }
}

// Fixed-width canonical fields followed by the exact UTF-8 search text. No hash
// collision can alias queries; offsets are checked against captured table sizes.
fn binding(request: Request<'_>, job: &Job) -> Result<[u8; 123], ViewError> {
    fn hex(out: &mut [u8], mut value: u64, job: &Job) -> Result<(), ViewError> {
        for byte in out.iter_mut().rev() {
            charge(job)?;
            *byte = b"0123456789abcdef"[(value & 15) as usize];
            value >>= 4;
        }
        Ok(())
    }
    let (lease, key, limit, _) = request.parts();
    let mut out = [b'0'; 123];
    out[0] = match request {
        Request::Hierarchy(_) => b'h',
        Request::Search(_) => b's',
    };
    for (i, byte) in key.session.0.into_iter().enumerate() {
        hex(&mut out[1 + i * 2..3 + i * 2], u64::from(byte), job)?;
    }
    hex(&mut out[33..49], key.design, job)?;
    hex(&mut out[49..57], u64::from(key.generation), job)?;
    hex(&mut out[57..73], key.epoch, job)?;
    hex(&mut out[73..89], key.revision, job)?;
    hex(&mut out[89..105], lease.0, job)?;
    hex(&mut out[105..113], u64::from(limit), job)?;
    if let Request::Hierarchy(q) = request
        && let Some(parent) = q.parent
    {
        hex(&mut out[113..115], u64::from(parent.kind.tag()), job)?;
        hex(&mut out[115..123], u64::from(parent.raw), job)?;
    }
    Ok(out)
}
fn equal(a: &[u8], b: &[u8], job: &Job) -> Result<bool, ViewError> {
    if a.len() != b.len() {
        return Ok(false);
    }
    for (a, b) in a.iter().zip(b) {
        charge(job)?;
        if a != b {
            return Ok(false);
        }
    }
    Ok(true)
}
fn start(
    request: Request<'_>,
    binding: &[u8; 123],
    total: u64,
    job: &Job,
) -> Result<u64, ViewError> {
    let Some(cursor) = request.parts().3 else {
        return Ok(0);
    };
    let bytes = cursor.0.as_bytes();
    if bytes.len() != 139 + request.text().len()
        || !equal(&bytes[..123], binding, job)?
        || !equal(&bytes[139..], request.text().as_bytes(), job)?
    {
        return Err(invalid("cursor does not match query and view key"));
    }
    let mut offset = 0u64;
    for byte in &bytes[123..139] {
        charge(job)?;
        let digit = match byte {
            b'0'..=b'9' => byte - b'0',
            b'a'..=b'f' => byte - b'a' + 10,
            _ => return Err(invalid("cursor offset is not canonical")),
        };
        offset = (offset << 4) | u64::from(digit);
    }
    if offset == 0 || offset >= total {
        return Err(invalid("cursor offset exceeds query rows"));
    }
    Ok(offset)
}
fn cursor(
    request: Request<'_>,
    binding: &[u8; 123],
    offset: u64,
    job: &Job,
) -> Result<Cursor, ViewError> {
    let mut out = String::new();
    out.try_reserve_exact(139 + request.text().len())
        .map_err(|_| exhausted("cannot allocate cursor"))?;
    for byte in binding {
        charge(job)?;
        out.push(char::from(*byte));
    }
    for shift in (0..16).rev() {
        charge(job)?;
        out.push(char::from(
            b"0123456789abcdef"[((offset >> (shift * 4)) & 15) as usize],
        ));
    }
    append(&mut out, request.text(), job)?;
    Ok(Cursor(out))
}
fn contains(value: &str, text: &str, job: &Job) -> Result<bool, ViewError> {
    if text.is_empty() {
        charge(job)?;
        return Ok(true);
    }
    for window in value.as_bytes().windows(text.len()) {
        if equal(window, text.as_bytes(), job)? {
            return Ok(true);
        }
    }
    Ok(false)
}
pub(super) fn geometry(
    d: &Design,
    object: ObjectId,
    job: &Job,
) -> Result<ObjectGeometry, ViewError> {
    charge(job)?;
    let reason = if object.kind != ObjectKind::Instance
        || matches!(*d.insts.master.get(object.raw), MasterRef::Module(_))
    {
        GeometryUnavailable::AggregateUnavailable
    } else if *d.insts.status.get(object.raw) == PlaceStatus::Unplaced {
        GeometryUnavailable::Unplaced
    } else if let Some(rect) = scene::instance_box(d, object.raw, job)? {
        return Ok(ObjectGeometry::Available {
            bounds: [rect.lo.x, rect.lo.y, rect.hi.x, rect.hi.y],
        });
    } else {
        GeometryUnavailable::MissingMaster
    };
    Ok(ObjectGeometry::Unavailable { reason })
}

struct PageScan {
    objects: Vec<ObjectId>,
    next: Option<u64>,
    bytes: usize,
}
fn add_bytes(bytes: &mut usize, more: usize, limits: &Limits) -> Result<(), ViewError> {
    *bytes = bytes
        .checked_add(more)
        .ok_or_else(|| exhausted("selection response size overflow"))?;
    if *bytes as u64
        > limits
            .json_bytes
            .min(limits.output_bytes_per_client)
            .min(limits.frame_bytes)
    {
        return Err(exhausted("selection response exceeds byte limit"));
    }
    Ok(())
}

#[allow(
    clippy::too_many_arguments,
    reason = "one private bounded scan carries the exact request context"
)]
fn scan(
    d: &Design,
    scope: Scope,
    request: Request<'_>,
    start: u64,
    paths: &mut paths::Paths,
    limits: &Limits,
    job: &Job,
) -> Result<PageScan, ViewError> {
    let limit = request.parts().2 as usize;
    let mut page = PageScan {
        objects: vector(limit)?,
        next: None,
        bytes: 0,
    };
    add_bytes(&mut page.bytes, 2048, limits)?;
    for offset in start..count(d, scope) {
        charge(job)?;
        let Some(object) = candidate(d, scope, offset) else {
            continue;
        };
        let (name, owner, _) = fields(d, object);
        if name.len() > string_limit(limits) {
            return Err(exhausted("selection name exceeds string limit"));
        }
        let local = if object.kind == ObjectKind::Module {
            ""
        } else {
            name
        };
        let status = paths.path(d, owner, local, limits, job)?;
        if matches!(request, Request::Search(_))
            && !contains(name, request.text(), job)?
            && (status.is_some() || !contains(&paths.text, request.text(), job)?)
        {
            continue;
        }
        if page.objects.len() == limit {
            page.next = Some(offset);
            break;
        }
        // Include owned strings plus worst-case JSON escaping and fixed fields.
        let bytes = name
            .len()
            .checked_add(paths.text.len())
            .and_then(|n| n.checked_mul(7))
            .and_then(|n| n.checked_add(512))
            .ok_or_else(|| exhausted("selection response size overflow"))?;
        add_bytes(&mut page.bytes, bytes, limits)?;
        page.objects.push(object);
    }
    if page.next.is_some() {
        let bytes = 139 + request.text().len();
        if bytes > string_limit(limits) {
            return Err(exhausted("cursor exceeds string limit"));
        }
        add_bytes(&mut page.bytes, bytes * 7, limits)?;
    }
    Ok(page)
}

pub(super) fn query(
    catalog: &ViewCatalog,
    request: Request<'_>,
    limits: &Limits,
    job: &Job,
) -> Result<ViewOutput<QueryResult<Vec<SelectionObject>>>, ViewError> {
    let (lease, key, limit, _) = request.parts();
    let view = catalog.get(lease, key)?;
    request.validate(limits)?;
    charge(job)?;
    let d = &view.snapshot().design;
    let binding = binding(request, job)?;
    // Validate binding before resolving a changed parent, for a useful cursor error.
    let broad_total = u64::from(d.insts.len()) + u64::from(d.nets.len()) + 1;
    let offset = start(request, &binding, broad_total, job)?;
    let scope = scope(d, request)?;
    if request.parts().3.is_some() && offset >= count(d, scope) {
        return Err(invalid("cursor offset exceeds query rows"));
    }
    let budget: ViewBudget = catalog.budget();
    let mut paths = paths::Paths::new(d, limit as usize, limits, &budget, job)?;
    let page = scan(d, scope, request, offset, &mut paths, limits, job)?;
    let bytes = page
        .objects
        .len()
        .checked_mul(size_of::<SelectionObject>())
        .and_then(|n| n.checked_add(page.bytes))
        .ok_or_else(|| exhausted("selection output size overflow"))?;
    let credit = budget.reserve(bytes)?;
    let mut data = vector(page.objects.len())?;
    for object in page.objects {
        charge(job)?;
        let (name, owner, bit) = fields(d, object);
        let local = if object.kind == ObjectKind::Module {
            ""
        } else {
            name
        };
        let path = match paths.path(d, owner, local, limits, job)? {
            Some(reason) => ObjectPath::Unavailable { reason },
            None => ObjectPath::Available {
                path: owned(&paths.text, job)?,
            },
        };
        data.push(SelectionObject {
            object,
            name: owned(name, job)?,
            bit,
            path,
            geometry: geometry(d, object, job)?,
        });
    }
    let next = page
        .next
        .map(|offset| cursor(request, &binding, offset, job))
        .transpose()?;
    Ok(ViewOutput {
        data: QueryResult {
            key,
            data,
            truncated: next.is_some(),
            next,
        },
        _credit: credit,
    })
}
