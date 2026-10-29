//! Metered adaptation of the database's boundary matching and minimum-root classes.

use super::{charge, net_live};
use crate::view::selection::{instance_live, module_live, paths::Paths};
use sc_core::id::{PinId, PortId};
use sc_db::{Design, MasterRef};
use sc_kernel::Job;
use sc_view::error::ViewError;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct BoundaryPort {
    module: u32,
    name: u32,
    bit: Option<i32>,
    raw: u32,
    net: u32,
}
impl BoundaryPort {
    fn key(self) -> (u32, u32, Option<i32>) {
        (self.module, self.name, self.bit)
    }
}

/// Every parent step checks cancellation. Linking the larger root to the smaller
/// preserves the database's canonical lowest-ID representative.
pub(super) fn find(parent: &mut [u32], mut raw: u32, job: &Job) -> Result<u32, ViewError> {
    loop {
        charge(job)?;
        let up = parent[raw as usize];
        if up == raw {
            return Ok(raw);
        }
        parent[raw as usize] = parent[up as usize];
        raw = parent[raw as usize];
    }
}

fn sift(ports: &mut [BoundaryPort], mut root: usize, job: &Job) -> Result<(), ViewError> {
    while root < ports.len() / 2 {
        charge(job)?;
        let mut child = root * 2 + 1;
        if child + 1 < ports.len() && ports[child] < ports[child + 1] {
            child += 1;
        }
        if ports[root] >= ports[child] {
            break;
        }
        ports.swap(root, child);
        root = child;
    }
    Ok(())
}

fn sort(ports: &mut [BoundaryPort], job: &Job) -> Result<(), ViewError> {
    for root in (0..ports.len() / 2).rev() {
        charge(job)?;
        sift(ports, root, job)?;
    }
    for end in (1..ports.len()).rev() {
        charge(job)?;
        ports.swap(0, end);
        sift(&mut ports[..end], 0, job)?;
    }
    Ok(())
}

fn lookup(
    ports: &[BoundaryPort],
    key: (u32, u32, Option<i32>),
    job: &Job,
) -> Result<Option<u32>, ViewError> {
    let (mut lo, mut hi) = (0, ports.len());
    while lo < hi {
        charge(job)?;
        let mid = lo + (hi - lo) / 2;
        if ports[mid].key() < key {
            lo = mid + 1;
        } else {
            hi = mid;
        }
    }
    charge(job)?;
    Ok(ports.get(lo).filter(|p| p.key() == key).map(|p| p.net))
}

pub(super) fn join(
    d: &Design,
    paths: &Paths,
    parent: &mut [u32],
    ports: &mut Vec<BoundaryPort>,
    job: &Job,
) -> Result<(), ViewError> {
    for raw in 0..d.ports.len() {
        charge(job)?;
        let module = d.ports.module.get(raw).raw();
        if !*d.ports.alive.get(raw) || !module_live(d, module) || paths.status(module).is_some() {
            continue;
        }
        let Some(net) = d
            .ports
            .net_of(PortId::new(raw))
            .filter(|n| net_live(d, n.raw()))
        else {
            continue;
        };
        ports.push(BoundaryPort {
            module,
            name: d.ports.name.get(raw).raw(),
            bit: d.ports.bit_of(PortId::new(raw)),
            raw,
            net: net.raw(),
        });
    }
    sort(ports, job)?;
    for raw in 0..d.pins.len() {
        charge(job)?;
        let inst = d.pins.inst.get(raw).raw();
        if !*d.pins.alive.get(raw)
            || !instance_live(d, inst)
            || paths.status(d.insts.parent.get(inst).raw()).is_some()
        {
            continue;
        }
        let MasterRef::Module(child) = *d.insts.master.get(inst) else {
            continue;
        };
        if paths.status(child.raw()).is_some() {
            continue;
        }
        let Some(outer) = (*d.pins.net.get(raw)).filter(|n| net_live(d, n.raw())) else {
            continue;
        };
        let key = (
            child.raw(),
            d.pins.port.get(raw).raw(),
            d.pins.bit_of(PinId::new(raw)),
        );
        if let Some(inner) = lookup(ports, key, job)? {
            let a = find(parent, outer.raw(), job)?;
            let b = find(parent, inner, job)?;
            parent[a.max(b) as usize] = a.min(b);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use sc_view::error::ErrorKind;

    #[test]
    fn sort_and_lookup_are_metered_and_preserve_option_bits() {
        let make = |raw, bit| BoundaryPort {
            module: 0,
            name: 1,
            bit,
            raw,
            net: raw,
        };
        let mut ports = [
            make(3, Some(0)),
            make(2, Some(i32::MIN)),
            make(1, None),
            make(0, Some(0)),
        ];
        let error = sort(&mut ports, &Job::new(Some(2))).unwrap_err();
        assert_eq!(error.kind, ErrorKind::ResourceExhausted);
        assert!(error.message.contains("work"));
        sort(&mut ports, &Job::new(None)).unwrap();
        assert_eq!(
            lookup(&ports, (0, 1, None), &Job::new(None)).unwrap(),
            Some(1)
        );
        assert_eq!(
            lookup(&ports, (0, 1, Some(i32::MIN)), &Job::new(None)).unwrap(),
            Some(2)
        );
        assert_eq!(
            lookup(&ports, (0, 1, Some(0)), &Job::new(None)).unwrap(),
            Some(0)
        );
        let error = lookup(&ports, (0, 1, Some(0)), &Job::new(Some(1))).unwrap_err();
        assert_eq!(error.kind, ErrorKind::ResourceExhausted);
        assert!(error.message.contains("work"));
    }
}
