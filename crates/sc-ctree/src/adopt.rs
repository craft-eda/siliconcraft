//! `cts.adopt`: the record of the clock trees already in a netlist, for example built by
//! another tool.
//!
//! Each clock source starts a tree; the trace follows repeaters to the leaves; the output of
//! each gate it ends in starts a tree below. Trees of one wave (the clock sources, then the
//! gates found by the wave before) are traced in parallel, one task per tree; the record sorts
//! them by root, so the result is the same at any thread count. Memory: the pin table of the
//! design as nets (8 bytes a pin) for the whole command, and per task the nodes of its tree.

use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;

use sc_api::diag::Diagnostic;
use sc_core::id::{NetId, PinId};
use sc_core::names::NameLookup;
use sc_db::{Design, MasterRef};

use crate::codes::{NO_CLOCK, NO_LIBRARY, NOT_FLAT, ROOT_NO_NET, VIRTUAL_CLOCK};
use crate::netlist::{View, obj_name, pin_live, pin_net};
use crate::record::{ClockTreeRecord, Obj, Tree, TreeMeta, UserData};
use crate::trace::{AllLoads, Keep, Traced, trace};

/// A clock and its source, as the caller resolved it from the constraints.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClockSource {
    /// The clock name.
    pub clock: String,
    /// The pin or port the clock is defined on; `None` for a virtual clock.
    pub obj: Option<Obj>,
}

/// The result of an adoption.
#[derive(Debug)]
pub struct Adopted {
    /// The live record.
    pub record: ClockTreeRecord,
    /// Notes: virtual clocks.
    pub notes: Vec<Diagnostic>,
}

/// Checks that `d` is flat: a top module whose instances are all library cells. One parallel
/// pass over the instance table in fixed blocks.
///
/// # Errors
/// `CTR0001` naming the first instance of a module, or when there is no top module.
pub fn check_flat(d: &Design) -> Result<(), Diagnostic> {
    const BLOCK: u32 = 1 << 16;
    if d.top.is_none() {
        return Err(Diagnostic::new(NOT_FLAT, "the design has no top module"));
    }
    let n = d.insts.len();
    let blocks: Vec<u32> = (0..n.div_ceil(BLOCK)).collect();
    let firsts = sc_kernel::try_map(&blocks, |_, &b| {
        let lo = b * BLOCK;
        Ok((lo..lo.saturating_add(BLOCK).min(n)).find(|&i| {
            *d.insts.alive.get(i) && matches!(*d.insts.master.get(i), MasterRef::Module(_))
        }))
    })?;
    if let Some(i) = firsts.into_iter().flatten().next() {
        return Err(Diagnostic::new(
            NOT_FLAT,
            format!(
                "instance `{}` is an instance of a module; run design.flatten first",
                d.name(*d.insts.name.get(i))
            ),
        ));
    }
    Ok(())
}

/// The net a root drives.
fn root_net(v: &View<'_>, obj: Obj) -> Option<NetId> {
    let d = v.d;
    match obj {
        Obj::Pin(p) => {
            if !pin_live(d, p) {
                return None;
            }
            let (m, ix, _) = v.master_pin(p)?;
            (m.pins[ix].direction == sc_db::library::PinDirection::Output)
                .then(|| pin_net(d, p))
                .flatten()
        }
        Obj::Port(p) => (p.raw() < d.ports.len() && d.ports.is_alive(p))
            .then(|| d.ports.net_of(p))
            .flatten()
            .filter(|n| n.raw() < d.nets.len() && d.nets.is_alive(*n)),
        Obj::Point => None,
    }
}

/// Derives the record of the trees in `d` from the clock `sources`, keeping `user`.
///
/// # Errors
/// `CTR0001` for a design that is not flat, `CTR0006` without a library set, `CTR0004`
/// without a clock source, `CTR0002` for a source that drives no net, `CTR0003` for a trace
/// that reaches a net twice, `CTR0007` for a trace that gives no tree, `CTR0008` for trees
/// that share a node or a net.
pub fn adopt(
    d: &Design,
    sources: &[ClockSource],
    user: Arc<UserData>,
) -> Result<Adopted, Diagnostic> {
    check_flat(d)?;
    if d.libs.is_none() {
        return Err(Diagnostic::new(NO_LIBRARY, "the design has no library set"));
    }
    let mut notes = Vec::new();
    // The clocks of each source, in source order of the key.
    let mut roots: BTreeMap<u64, (Obj, Vec<String>)> = BTreeMap::new();
    for s in sources {
        match s.obj {
            None => notes.push(Diagnostic::new(
                VIRTUAL_CLOCK,
                format!("clock `{}` has no source, so it has no tree", s.clock),
            )),
            Some(o) => {
                let Some(k) = o.key() else { continue };
                roots
                    .entry(k)
                    .or_insert((o, Vec::new()))
                    .1
                    .push(s.clock.clone());
            }
        }
    }
    if roots.is_empty() {
        return Err(Diagnostic::new(
            NO_CLOCK,
            "no clock of the constraints is defined on a pin or port",
        ));
    }
    let view = View::new(d, roots.keys().copied().collect())
        .ok_or_else(|| Diagnostic::new(NO_LIBRARY, "the design has no library set"))?;
    let mut wave: Vec<(Obj, NetId, TreeMeta)> = Vec::with_capacity(roots.len());
    for (o, clocks) in roots.values() {
        let Some(n) = root_net(&view, *o) else {
            return Err(Diagnostic::new(
                ROOT_NO_NET,
                format!(
                    "clock {} is defined on `{}`, which drives no net",
                    clocks.join(", "),
                    obj_name(d, *o)
                ),
            ));
        };
        wave.push((*o, n, TreeMeta::adopted(clocks.clone(), None)));
    }
    let loads = AllLoads::build(d)?;
    let mut known: HashSet<u64> = roots.keys().copied().collect();
    let mut trees: Vec<Tree> = Vec::new();
    // Gate input of each clock root that is also the output of a gate.
    let mut gate_of_root: Vec<(u64, PinId)> = Vec::new();
    let keep = Keep::none();
    while !wave.is_empty() {
        let traced: Vec<Traced> = sc_kernel::try_map(&wave, |_, (o, n, meta)| {
            trace(&view, &loads, meta.clone(), *o, *n, &keep)
                .map_err(|e| e.diagnostic(d, &meta.clocks))
        })?;
        let mut next = Vec::new();
        for t in traced {
            let mut gates = t.gates.clone();
            gates.sort_unstable();
            for (gin, gout) in gates {
                let Some(out) = gout else { continue };
                let obj = Obj::Pin(out);
                let Some(k) = obj.key() else { continue };
                if roots.contains_key(&k) {
                    gate_of_root.push((k, gin));
                    continue;
                }
                let Some(n) = pin_net(d, out) else { continue };
                if known.insert(k) {
                    next.push((
                        obj,
                        n,
                        TreeMeta::adopted(t.tree.meta().clocks.clone(), Some(gin)),
                    ));
                }
            }
            trees.push(t.tree);
        }
        wave = next;
    }
    gate_of_root.sort_unstable();
    for t in &mut trees {
        if let Some(k) = t.root().key()
            && let Ok(i) = gate_of_root.binary_search_by_key(&k, |e| e.0)
        {
            t.set_parent_gate(gate_of_root[i].1);
        }
    }
    let record = ClockTreeRecord::live(trees.into_iter().map(Arc::new).collect(), user)
        .map_err(|e| Diagnostic::new(crate::codes::TREES_MEET, format!("the trees {e}")))?;
    Ok(Adopted { record, notes })
}
