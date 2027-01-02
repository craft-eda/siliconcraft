//! `cts.adopt`: the record of the clock trees already in a netlist, for example built by
//! another tool.
//!
//! Each clock source starts a tree; the trace follows repeaters to the leaves; the output of
//! each gate it ends in starts a tree below. A plain gate that leads to no clock pin is a sink
//! and starts none (`lead.rs`). Trees of one wave (the clock sources, then the
//! gates found by the wave before) are traced in parallel, one task per tree; the record sorts
//! them by root, so the result is the same at any thread count. Memory: the pin table of the
//! design as nets (8 bytes a pin) for the whole command, and per task the nodes of its tree.

use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;

use craft_api::diag::Diagnostic;
use craft_core::id::{NetId, PinId};
use craft_db::{Design, MasterRef, PortDir};

use crate::codes::{
    NO_CLOCK, NO_LIBRARY, NOT_FLAT, ONLY_OUTPUT_PORTS, OUTPUT_PORT_CLOCK, ROOT_NO_NET,
    VIRTUAL_CLOCK,
};
use crate::lead::{Leads, end_at_data};
use crate::netlist::{Load, View, obj_name, pin_live, pin_net};
use crate::record::{ClockTreeRecord, Obj, Role, Tree, TreeMeta, UserData};
use crate::trace::{AllLoads, GateEnd, Keep, Traced, trace};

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
    /// Notes: virtual clocks and clocks on output ports.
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
    let firsts = craft_kernel::try_map(&blocks, |_, &b| {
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
                d.inst_name(i)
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
            (m.pins[ix].direction == craft_db::library::PinDirection::Output)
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

/// Whether `obj` is an output port of `d`. Such a port is a load of its net, so a clock defined
/// on it starts no tree.
fn is_output_port(d: &Design, obj: Obj) -> bool {
    matches!(obj, Obj::Port(p)
        if p.raw() < d.ports.len() && *d.ports.dir.get(p.raw()) == PortDir::Output)
}

/// Derives the record of the trees in `d` from the clock `sources`, keeping `user`.
///
/// # Errors
/// `CTR0001` for a design that is not flat, `CTR0006` without a library set, `CTR0004`
/// without a clock source, `CTR0010` when every clock source is an output port, `CTR0002` for
/// a source that drives no net, `CTR0003` for a trace that reaches a net twice, `CTR0007` for a
/// trace that gives no tree, `CTR0008` for trees that share a node or a net.
pub fn adopt(
    d: &Design,
    sources: &[ClockSource],
    user: Arc<UserData>,
) -> Result<Adopted, Diagnostic> {
    adopt_stopping_at(d, sources, user, &[])
}

/// The source object and the clocks of each source, by object key.
type Roots = BTreeMap<u64, (Obj, Vec<String>)>;

/// The clocks of each source by object key, in source order, and the notes of the clocks that
/// have no tree.
fn clock_roots(
    d: &Design,
    sources: &[ClockSource],
) -> Result<(Roots, Vec<Diagnostic>), Diagnostic> {
    let mut notes = Vec::new();
    // The clocks of each source, in source order of the key.
    let mut roots: Roots = BTreeMap::new();
    let mut on_output_port = false;
    for s in sources {
        match s.obj {
            None => notes.push(Diagnostic::new(
                VIRTUAL_CLOCK,
                format!("clock `{}` has no source, so it has no tree", s.clock),
            )),
            Some(o) if is_output_port(d, o) => {
                on_output_port = true;
                notes.push(Diagnostic::new(
                    OUTPUT_PORT_CLOCK,
                    format!(
                        "clock `{}` is defined on output port `{}`, which drives nothing in the design, so it has no tree",
                        s.clock,
                        obj_name(d, o)
                    ),
                ));
            }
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
    if roots.is_empty() && on_output_port {
        return Err(Diagnostic::new(
            ONLY_OUTPUT_PORTS,
            "every clock of the constraints with a source is defined on an output port",
        ));
    }
    if roots.is_empty() {
        return Err(Diagnostic::new(
            NO_CLOCK,
            "no clock of the constraints is defined on a pin or port",
        ));
    }
    Ok((roots, notes))
}

/// [`adopt`] with the repeaters whose output pins are `stops` as gates: each ends the tree above
/// and its output starts a tree below, as the source of another clock does.
///
/// # Errors
/// As [`adopt`].
pub fn adopt_stopping_at(
    d: &Design,
    sources: &[ClockSource],
    user: Arc<UserData>,
    stops: &[PinId],
) -> Result<Adopted, Diagnostic> {
    check_flat(d)?;
    if d.libs.is_none() {
        return Err(Diagnostic::new(NO_LIBRARY, "the design has no library set"));
    }
    let (roots, notes) = clock_roots(d, sources)?;
    let view_roots = roots
        .keys()
        .copied()
        .chain(stops.iter().filter_map(|&p| Obj::Pin(p).key()))
        .collect();
    let view = View::new(d, view_roots)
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
    let mut behind = Leads::new(roots.keys().copied().collect());
    while !wave.is_empty() {
        let mut traced: Vec<Traced> = craft_kernel::try_map(&wave, |_, (o, n, meta)| {
            trace(&view, &loads, meta.clone(), *o, *n, &keep)
                .map_err(|e| e.diagnostic(d, &meta.clocks))
        })?;
        end_at_data(&view, &loads, &mut behind, &mut traced)?;
        let mut next = Vec::new();
        for t in traced {
            let mut gates = t.gates.clone();
            gates.sort_unstable();
            for GateEnd { pin: gin, out, .. } in gates {
                let Some(out) = out else { continue };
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

/// The output pins of the inverters a rebuild must keep, ascending: without them a sink would
/// see the inverted clock. In each tree, the topmost inverter with a leaf below it at an odd
/// number of inverters from the driver that stays is kept, and counting starts again at its
/// output. An inverter whose leaves are all even goes, with those below it.
///
/// One sweep per tree, leaves up and root down: memory is one array per tree, sized by the
/// tree. The trees run in parallel, each its own task, placed in tree order. The work per tree
/// is in proportion to its nodes, and is small against the trace that made them.
///
/// # Errors
/// `CTR0006` without a library set.
pub fn kept_inverters(d: &Design, rec: &ClockTreeRecord) -> Result<Vec<PinId>, Diagnostic> {
    let view = View::new(d, Vec::new())
        .ok_or_else(|| Diagnostic::new(NO_LIBRARY, "the design has no library set"))?;
    let parts = craft_kernel::try_map(rec.trees(), |_, t| Ok(kept_in_tree(&view, t)))?;
    let mut out: Vec<PinId> = parts.into_iter().flatten().collect();
    out.sort_unstable();
    Ok(out)
}

fn kept_in_tree(view: &View<'_>, t: &Tree) -> Vec<PinId> {
    let len = t.len() as usize;
    // Per node: a leaf below it with an even and with an odd number of inverters from its
    // input, the node itself included.
    let mut below = vec![[false; 2]; len];
    for i in (0..t.len()).rev() {
        let ix = i as usize;
        let role = t.role(i);
        if matches!(role, Role::Sink | Role::Gate) {
            below[ix][0] = true;
        }
        if role == Role::Inverter {
            below[ix].swap(0, 1);
        }
        if let Some(q) = t.parent(i) {
            let [even, odd] = below[ix];
            below[q as usize][0] |= even;
            below[q as usize][1] |= odd;
        }
    }
    let mut out = Vec::new();
    // Per node: an odd number of inverters that go between the driver that stays and its output.
    let mut odd = vec![false; len];
    for i in 1..t.len() {
        let ix = i as usize;
        let up = t.parent(i).is_some_and(|q| odd[q as usize]);
        odd[ix] = up;
        if t.role(i) != Role::Inverter {
            continue;
        }
        odd[ix] = !up;
        if up || !below[ix][1] {
            continue;
        }
        odd[ix] = false;
        if let Obj::Pin(p) = t.obj(i)
            && let Load::Repeater(_, Some(o)) = view.load(p)
        {
            out.push(o);
        }
    }
    out
}

/// The output pins of the buffers marked keep on the trees of `rec`, ascending: a boundary
/// buffer, which the flow keeps where a constraint names a pin of a dissolved scope, and any other
/// buffer the flow marks. The build cannot take such a buffer out and cannot size it away, so it
/// works as a gate: it ends the tree above and its output starts a tree of its own.
///
/// One scan of the nodes of each tree, in parallel by tree; memory is the list of the pins.
///
/// # Errors
/// `CTR0006` without a library set.
pub fn kept_buffers(d: &Design, rec: &ClockTreeRecord) -> Result<Vec<PinId>, Diagnostic> {
    let view = View::new(d, Vec::new())
        .ok_or_else(|| Diagnostic::new(NO_LIBRARY, "the design has no library set"))?;
    let parts = craft_kernel::try_map(rec.trees(), |_, t| {
        let mut out = Vec::new();
        for i in 0..t.len() {
            if t.role(i) != Role::Buffer {
                continue;
            }
            if let Obj::Pin(p) = t.obj(i)
                && d.insts.keep_of(*d.pins.inst.get(p.raw()))
                && let Load::Repeater(_, Some(o)) = view.load(p)
            {
                out.push(o);
            }
        }
        Ok(out)
    })?;
    let mut out: Vec<PinId> = parts.into_iter().flatten().collect();
    out.sort_unstable();
    Ok(out)
}

/// [`adopt`] for a rebuild of the trees: the record has the inverters of [`kept_inverters`] and
/// the buffers of [`kept_buffers`] as gates, so every repeater left in it can go. Returns the
/// record and those output pins, ascending.
///
/// # Errors
/// As [`adopt`].
pub fn adopt_to_rebuild(
    d: &Design,
    sources: &[ClockSource],
    user: Arc<UserData>,
) -> Result<(Adopted, Vec<PinId>), Diagnostic> {
    let a = adopt(d, sources, Arc::clone(&user))?;
    let mut kept = kept_inverters(d, &a.record)?;
    kept.extend(kept_buffers(d, &a.record)?);
    kept.sort_unstable();
    kept.dedup();
    if kept.is_empty() {
        return Ok((a, kept));
    }
    Ok((adopt_stopping_at(d, sources, user, &kept)?, kept))
}
