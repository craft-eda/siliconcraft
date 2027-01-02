//! The transaction hook of the record: a commit that flattens the design brings the chain
//! cells to their new instances before it is published.
//!
//! `design.flatten` is a bulk transaction (its operations are not listed): it deletes the
//! instances of the modules it expands and adds their cells to the top module under the joined
//! name (`path/name`), and it sets the hierarchy record. The hook runs only when the hierarchy
//! record of the design after the commit is a flat one that differs from the record before. It
//! finds the instances the scan record names that were alive before and are dead after, reads
//! the scope of each from the recorded hierarchy (the one kept scope that is of the module the
//! cell was in, and below it the copy of the scope of the module that the cell lay in; a module
//! with several scopes is ambiguous and its cells are left), and finds the new instance by its
//! scope and local name among the rows the commit appended, and its pins by name. Nothing
//! else is followed: a deleted cell that is not a flatten stays named, and the next rule check
//! reports it (`DFT0001`).
//!
//! Cost: one pass over the scopes of the hierarchy, one binary search per named instance, and the
//! rows the flatten appended (one pass over the new instances, which the flatten itself wrote).

use std::collections::HashMap;
use std::sync::Arc;

use craft_core::id::{InstId, ModuleId, NameId, PinId, ScopeId};
use craft_core::names::NameLookup;
use craft_db::{Absorbed, CommitCx, HIER, HierRecord};

use crate::record::{Chain, ChainCell, GONE, ScanEnd, ScanRecord};

pub(crate) fn absorb(rec: &ScanRecord, cx: &CommitCx<'_>) -> Absorbed {
    let Some(after_h) = craft_db::hierarchy::scoped(cx.after) else {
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
    let mut added: Option<HashMap<(ScopeId, NameId), InstId>> = None;
    // The scope of the instance of each module that has exactly one occurrence below the top,
    // by the path of that occurrence in the design before the flatten: a module that two
    // instances share has no one scope for its cells, so its cells are left (a chain cell
    // would have to be two cells).
    let tops = craft_db::TopScopes::of(after);
    let by_path = tops.by_path();
    let mut scopes: HashMap<ModuleId, ScopeId> = HashMap::new();
    {
        let h = craft_db::occurrence::DesignHier::new(before);
        let counts = craft_db::occurrence::occurrence_counts(&h);
        let occ = craft_db::occurrence::occurrences_once(&h);
        for (o, &m) in (0_u32..).zip(occ.modules()) {
            if occ.parents()[o as usize] == craft_db::occurrence::NO_PARENT
                || counts.get(&m).copied() != Some(1)
            {
                continue;
            }
            let joined = occ.joined(o, &craft_core::hier_name::SEP.to_string());
            let path = joined
                .strip_suffix(craft_core::hier_name::SEP)
                .unwrap_or(&joined);
            if let Some(&scope) = by_path.get(path) {
                scopes.insert(m, scope);
            }
        }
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
        let Some(&scope) = scopes.get(&module) else {
            continue;
        };
        // The cell lies in the scope of the expanded instance, or in the copy of the scope of its
        // module that it lay in (its path inside the module joined to the path of the instance).
        let inner = *before.insts.scope.get(old.raw());
        let target = if inner.is_root() {
            scope
        } else {
            let inside = before.scopes.path_of(inner).map_or("", |p| before.name(p));
            let above = craft_db::hierarchy::scope_path(after, scope.raw()).unwrap_or("");
            let path = craft_core::hier_name::object(above, inside);
            match by_path.get(path.as_str()) {
                Some(&t) => t,
                None => continue,
            }
        };
        let local = before.inst_local_id(old);
        let table = added.get_or_insert_with(|| {
            (before.insts.len()..after.insts.len())
                .map(InstId::new)
                .filter(|&i| after.insts.is_alive(i))
                .map(|i| ((*after.insts.scope.get(i.raw()), after.inst_local_id(i)), i))
                .collect()
        });
        if let Some(&new) = table.get(&(target, local)) {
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
