//! Bounded logical endpoints and boundary-joined net inspection.

mod classes;
mod cursor;

use super::{
    ViewCatalog,
    properties::ViewOutput,
    scene,
    selection::{charge, instance_live, module_live, owned, paths::Paths, vector},
};
use sc_core::id::{PinId, PortId};
use sc_db::Design;
use sc_kernel::Job;
use sc_view::{
    ObjectId, ObjectKind, Validate,
    error::{ErrorKind, ViewError},
    limits::Limits,
    request::NetQuery,
    response::{
        ConnectionKind, EndpointGeometry, JoinedNet, LogicalConnection, NetEndpoint, NetPage,
        QueryResult,
    },
};
use std::mem::size_of;

fn exhausted(message: &'static str) -> ViewError {
    ViewError::new(ErrorKind::ResourceExhausted, message)
}
fn invalid(message: &'static str) -> ViewError {
    ViewError::new(ErrorKind::InvalidParams, message)
}
fn object(kind: ObjectKind, raw: u32) -> ObjectId {
    ObjectId { kind, raw }
}
fn net_live(d: &Design, raw: u32) -> bool {
    raw < d.nets.len() && *d.nets.alive.get(raw) && module_live(d, d.nets.parent.get(raw).raw())
}

#[derive(Clone, Copy)]
struct Endpoint {
    object: ObjectId,
    owner: ObjectId,
    net: u32,
    name: u32,
    bit: Option<i32>,
}
fn endpoint(d: &Design, offset: u64) -> Option<Endpoint> {
    if offset < u64::from(d.pins.len()) {
        let raw = u32::try_from(offset).ok()?;
        let inst = d.pins.inst.get(raw).raw();
        if !*d.pins.alive.get(raw) || !instance_live(d, inst) {
            return None;
        }
        let net = (*d.pins.net.get(raw))?.raw();
        net_live(d, net).then(|| Endpoint {
            object: object(ObjectKind::Pin, raw),
            owner: object(ObjectKind::Instance, inst),
            net,
            name: d.pins.port.get(raw).raw(),
            bit: d.pins.bit_of(PinId::new(raw)),
        })
    } else {
        let raw = u32::try_from(offset - u64::from(d.pins.len())).ok()?;
        let module = d.ports.module.get(raw).raw();
        if !*d.ports.alive.get(raw) || !module_live(d, module) {
            return None;
        }
        let net = d.ports.net_of(PortId::new(raw))?.raw();
        net_live(d, net).then(|| Endpoint {
            object: object(ObjectKind::Port, raw),
            owner: object(ObjectKind::Module, module),
            net,
            name: d.ports.name.get(raw).raw(),
            bit: d.ports.bit_of(PortId::new(raw)),
        })
    }
}

fn add_bytes(bytes: &mut usize, more: usize, limits: &Limits) -> Result<(), ViewError> {
    *bytes = bytes
        .checked_add(more)
        .ok_or_else(|| exhausted("net response size overflow"))?;
    if *bytes as u64
        > limits
            .json_bytes
            .min(limits.frame_bytes)
            .min(limits.output_bytes_per_client)
    {
        return Err(exhausted("net response exceeds byte limit"));
    }
    Ok(())
}

/// Inspect one real raw net and, where unique, its joined boundary class.
///
/// # Errors
/// Rejects stale keys or leases, dead nets, invalid cursors, and exhausted work or storage.
#[allow(
    clippy::too_many_lines,
    reason = "one admitted request owns scratch and output lifetimes"
)]
pub fn query(
    catalog: &ViewCatalog,
    q: &NetQuery,
    limits: &Limits,
    job: &Job,
) -> Result<ViewOutput<QueryResult<NetPage>>, ViewError> {
    let view = catalog.get(q.lease, q.key)?;
    q.validate(limits)?;
    charge(job)?;
    let binding = cursor::binding(q);
    let offset = cursor::start(q, &binding, job)?;
    let d = &view.snapshot().design;
    if !net_live(d, q.net.raw) {
        return Err(invalid("net is not a live row with a live owner"));
    }
    let budget = catalog.budget();
    let paths = Paths::new(d, 0, limits, &budget, job)?;
    let reason = paths.joined_status(d.nets.parent.get(q.net.raw).raw(), job)?;
    let count = if reason.is_none() {
        d.nets.len() as usize
    } else {
        0
    };
    let port_count = if reason.is_none() {
        d.ports.len() as usize
    } else {
        0
    };
    let page_count = q.limit as usize;
    let scratch_bytes = count
        .checked_mul(size_of::<u32>())
        .and_then(|n| {
            port_count
                .checked_mul(size_of::<classes::BoundaryPort>())
                .and_then(|p| n.checked_add(p))
        })
        .and_then(|n| {
            page_count
                .checked_mul(size_of::<Endpoint>())
                .and_then(|p| n.checked_add(p))
        })
        .ok_or_else(|| exhausted("net scratch size overflow"))?;
    // Declared first so every vector is destroyed before its reservation.
    let _scratch = budget.reserve(scratch_bytes)?;
    let mut parent = vector(count)?;
    for raw in 0..count {
        charge(job)?;
        parent.push(u32::try_from(raw).map_err(|_| exhausted("net ID overflow"))?);
    }
    let mut ports = vector(port_count)?;
    let mut selected = vector(page_count)?;
    let joined = if let Some(reason) = reason {
        JoinedNet::Unavailable { reason }
    } else {
        classes::join(d, &paths, &mut parent, &mut ports, job)?;
        JoinedNet::Available {
            net: object(ObjectKind::Net, classes::find(&mut parent, q.net.raw, job)?),
        }
    };
    let wanted = match joined {
        JoinedNet::Available { net } => net.raw,
        JoinedNet::Unavailable { .. } => q.net.raw,
    };
    let mut total = 0u64;
    let mut bytes = 0usize;
    add_bytes(&mut bytes, 2048, limits)?;
    for raw in 0..u64::from(d.pins.len()) + u64::from(d.ports.len()) {
        charge(job)?;
        let Some(endpoint) = endpoint(d, raw) else {
            continue;
        };
        let representative = if reason.is_none() {
            classes::find(&mut parent, endpoint.net, job)?
        } else {
            endpoint.net
        };
        if representative != wanted {
            continue;
        }
        if total >= offset && selected.len() < page_count {
            let name: &str = d.names.get(endpoint.name);
            if name.len() as u64 > limits.string_bytes.min(4096) {
                return Err(exhausted("endpoint name exceeds string limit"));
            }
            let entry_bytes = name
                .len()
                .checked_mul(7)
                .and_then(|n| n.checked_add(1024))
                .ok_or_else(|| exhausted("net output size overflow"))?;
            add_bytes(&mut bytes, entry_bytes, limits)?;
            selected.push(endpoint);
        }
        total += 1;
    }
    if q.cursor.is_some() && offset >= total {
        return Err(invalid("cursor offset exceeds net endpoints"));
    }
    let end = offset + selected.len() as u64;
    let has_next = end < total;
    if has_next {
        if cursor::LENGTH as u64 > limits.string_bytes.min(4096) {
            return Err(exhausted("net cursor exceeds string limit"));
        }
        add_bytes(&mut bytes, cursor::LENGTH * 7, limits)?;
    }
    let line_capacity = selected
        .len()
        .saturating_sub(1)
        .min(usize::try_from(limits.tile_records).unwrap_or(usize::MAX));
    let retained = selected
        .len()
        .checked_mul(size_of::<NetEndpoint>())
        .and_then(|n| {
            line_capacity
                .checked_mul(size_of::<LogicalConnection>())
                .and_then(|l| n.checked_add(l))
        })
        .and_then(|n| n.checked_add(bytes))
        .ok_or_else(|| exhausted("net output size overflow"))?;
    let credit = budget.reserve(retained)?;
    let mut endpoints = vector(selected.len())?;
    let mut connections = vector(line_capacity)?;
    let mut anchor = None;
    let mut unavailable_geometry = 0;
    let mut omitted_connections = 0;
    for entry in selected {
        charge(job)?;
        let geometry = scene::endpoint_geometry(d, entry.object, job)?;
        if let EndpointGeometry::Available { anchor: point, .. } = geometry {
            if let Some((source, first)) = anchor {
                if connections.len() < line_capacity {
                    let [x, y] = first;
                    connections.push(LogicalConnection {
                        kind: ConnectionKind::LogicalConnection,
                        from: source,
                        to: entry.object,
                        coordinates: [x, y, point[0], point[1]],
                    });
                } else {
                    omitted_connections += 1;
                }
            } else {
                anchor = Some((entry.object, point));
            }
        } else {
            unavailable_geometry += 1;
        }
        endpoints.push(NetEndpoint {
            object: entry.object,
            owner: entry.owner,
            name: owned(d.names.get(entry.name), job)?,
            bit: entry.bit,
            net: object(ObjectKind::Net, entry.net),
            geometry,
        });
    }
    let next = if has_next {
        Some(cursor::next(&binding, end, job)?)
    } else {
        None
    };
    Ok(ViewOutput {
        data: QueryResult {
            key: q.key,
            data: NetPage {
                net: q.net,
                joined,
                total_endpoints: total,
                omitted_endpoints: total - endpoints.len() as u64,
                unavailable_geometry,
                omitted_connections,
                endpoints,
                connections,
            },
            truncated: has_next || omitted_connections > 0,
            next,
        },
        _credit: credit,
    })
}
