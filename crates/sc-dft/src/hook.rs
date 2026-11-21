//! The transaction hook of the record: a commit that flattens the design brings the chain
//! cells to their new instances before it is published.
//!
//! `design.flatten` is a bulk transaction (its operations are not listed): it deletes the
//! instances of the modules it expands and adds their cells to the top module under the joined
//! name (`path/name`), and it sets the hierarchy record. The hook runs only when the hierarchy
//! record of the design after the commit is a flat one that differs from the record before. It
//! finds the instances the scan record names that were alive before and are dead after, reads
//! the scope of each from the recorded hierarchy (the one scope that is of the module the cell
//! was in; a module with several scopes is ambiguous and its cells are left), and finds the
//! new instance by name among the rows the commit appended, and its pins by name. Nothing
//! else is followed: a deleted cell that is not a flatten stays named, and the next rule check
//! reports it (`DFT0001`).
//!
//! Cost: one pass over the scopes of the hierarchy, one binary search per named instance, and the
//! rows the flatten appended (one pass over the new instances, which the flatten itself wrote).

use std::collections::HashMap;
use std::sync::Arc;

use sc_core::hier_name::{Form, HierPath};
use sc_core::id::{InstId, PinId};
use sc_core::names::NameLookup;
use sc_db::{Absorbed, CommitCx, HIER, HierRecord};

use crate::record::{Chain, ChainCell, GONE, ScanEnd, ScanRecord};

pub(crate) fn absorb(rec: &ScanRecord, cx: &CommitCx<'_>) -> Absorbed {
    let Some(after_h) = cx.after.ext::<HierRecord>(&HIER).filter(|h| h.is_flat()) else {
        return Absorbed::Keep;
    };
    if cx
        .before
        .ext::<HierRecord>(&HIER)
        .is_some_and(|b| b.shares_tree_with(after_h))
    {
        return Absorbed::Keep;
    }
    let (before, after) = (cx.before, cx.after);
    let mut moved: HashMap<InstId, InstId> = HashMap::new();
    let mut added: Option<HashMap<&str, InstId>> = None;
    // The scope of each module that has exactly one, by module name: one pass over the scopes.
    let mut scopes: HashMap<&str, Option<&str>> = HashMap::new();
    for h in after_h.insts() {
        scopes
            .entry(after_h.str(h.module))
            .and_modify(|e| *e = None)
            .or_insert(Some(after_h.str(h.path)));
    }
    for old in rec.insts() {
        if old.raw() >= before.insts.len()
            || !before.insts.is_alive(old)
            || (old.raw() < after.insts.len() && after.insts.is_alive(old))
        {
            continue;
        }
        let module = *before.insts.parent.get(old.raw());
        if module.raw() >= before.modules.len() {
            continue;
        }
        let module_name = before.name(*before.modules.name.get(module.raw()));
        let Some(&Some(path)) = scopes.get(module_name) else {
            continue;
        };
        let Ok(path) = HierPath::parse(Form::Flat, path) else {
            continue;
        };
        let local = before.name(*before.insts.name.get(old.raw()));
        let want = path.object(local);
        let table = added.get_or_insert_with(|| {
            (before.insts.len()..after.insts.len())
                .map(InstId::new)
                .filter(|&i| after.insts.is_alive(i))
                .map(|i| (after.name(*after.insts.name.get(i.raw())), i))
                .collect()
        });
        if let Some(&new) = table.get(want.as_str()) {
            moved.insert(old, new);
        }
    }
    if moved.is_empty() {
        return Absorbed::Keep;
    }
    let pin = |p: PinId| -> PinId {
        if p.raw() == GONE || p.raw() >= before.pins.len() {
            return p;
        }
        let old = *before.pins.inst.get(p.raw());
        let Some(&new) = moved.get(&old) else {
            return p;
        };
        let name = before.name(*before.pins.port.get(p.raw()));
        after
            .pins_of(new)
            .into_iter()
            .find(|&q| after.name(*after.pins.port.get(q.raw())) == name)
            .unwrap_or(p)
    };
    Absorbed::Replace(Arc::new(follow(rec, &moved, &pin)), Vec::new())
}

fn follow(
    rec: &ScanRecord,
    moved: &HashMap<InstId, InstId>,
    pin: &impl Fn(PinId) -> PinId,
) -> ScanRecord {
    let inst = |i: InstId| moved.get(&i).copied().unwrap_or(i);
    let end = |e: ScanEnd| match e {
        ScanEnd::Port(p) => ScanEnd::Port(p),
        ScanEnd::SharedPort { port, mux } => ScanEnd::SharedPort {
            port,
            mux: mux.map(inst),
        },
    };
    let mut inserted: Vec<InstId> = rec.inserted.iter().map(|i| inst(*i)).collect();
    inserted.sort_unstable();
    inserted.dedup();
    ScanRecord {
        ports: rec.ports.clone(),
        chains: rec
            .chains
            .iter()
            .map(|c| Chain {
                name: c.name.clone(),
                domain: c.domain,
                partition: c.partition.clone(),
                scan_in: end(c.scan_in),
                scan_out: end(c.scan_out),
                cells: c
                    .cells
                    .iter()
                    .map(|x| ChainCell {
                        inst: inst(x.inst),
                        si: pin(x.si),
                        so: pin(x.so),
                        inverted: x.inverted,
                        fixed: x.fixed,
                    })
                    .collect(),
            })
            .collect(),
        inserted,
    }
}
