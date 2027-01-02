//! `cts.remove`: takes the owned repeaters of the record out of the netlist and puts every
//! node behind them on the net of the nearest driver that stays.
//!
//! The plan is made per tree in parallel and merged in tree order; the edit is one
//! transaction. A node behind an odd number of removed inverters would see the inverted clock,
//! so the plan refuses it (`CTR0202`). Memory: per task the nodes of its tree, and the plan.
//!
//! The route segments and vias of the nets that go are deleted with them: they are the wires
//! of nets that no longer exist, and a net with routing cannot be deleted (`DB0040`). The
//! routing of the nets that stay is kept as it is; it no longer covers the pins moved onto
//! them, as after any netlist edit. Finding them is one pass over the segment and via tables
//! (the database keeps no index from a net to its routing), in fixed blocks in parallel.

use craft_api::diag::Diagnostic;
use craft_core::id::{InstId, NetId, PinId, PortId, SegId, ViaId};
use craft_db::{Design, Txn};

use crate::codes::{NO_TREE, ODD_INVERTERS};
use crate::netlist::{obj_name, pin_inst};
use crate::record::{ClockTreeRecord, Obj, Role, State, Tree};

/// The edits of a removal, in tree order.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RemovePlan {
    /// Pins put on another net.
    pub pins: Vec<(PinId, NetId)>,
    /// Ports put on another net.
    pub ports: Vec<(PortId, NetId)>,
    /// The repeaters taken out, ascending.
    pub insts: Vec<InstId>,
    /// The nets they drove, deleted after them, ascending.
    pub nets: Vec<NetId>,
    /// The route segments on those nets, ascending, deleted before them.
    pub segs: Vec<SegId>,
    /// The vias on those nets, ascending, deleted before them.
    pub vias: Vec<ViaId>,
}

/// The live rows `0..len` for which `on` holds, in fixed blocks in parallel, ascending.
fn rows_on(len: u32, on: impl Fn(u32) -> bool + Sync) -> Result<Vec<u32>, Diagnostic> {
    const BLOCK: u32 = 1 << 16;
    let blocks: Vec<u32> = (0..len.div_ceil(BLOCK)).collect();
    let parts = craft_kernel::try_map(&blocks, |_, &b| {
        let lo = b * BLOCK;
        Ok((lo..lo.saturating_add(BLOCK).min(len))
            .filter(|&i| on(i))
            .collect::<Vec<u32>>())
    })?;
    Ok(parts.into_iter().flatten().collect())
}

fn plan_tree(d: &Design, t: &Tree) -> Result<RemovePlan, Diagnostic> {
    let mut plan = RemovePlan::default();
    let len = t.len() as usize;
    // Per node, parents first: the net its children are on now (`cur`), the net they go to
    // (`to`: that of the nearest driver that stays) and whether an odd number of removed
    // inverters lies between that driver and them (`odd`).
    let mut cur: Vec<Option<NetId>> = vec![None; len];
    let mut to: Vec<Option<NetId>> = vec![None; len];
    let mut odd = vec![false; len];
    for i in 0..t.len() {
        let ix = i as usize;
        let role = t.role(i);
        let removed = role.is_repeater() && t.owned(i);
        let Some(q) = t.parent(i).map(|q| q as usize) else {
            cur[ix] = t.net(i);
            to[ix] = t.net(i);
            continue;
        };
        if role == Role::Steiner {
            (cur[ix], to[ix], odd[ix]) = (cur[q], to[q], odd[q]);
            continue;
        }
        if removed {
            cur[ix] = t.net(i);
            to[ix] = to[q];
            odd[ix] = odd[q] ^ (role == Role::Inverter);
            if let Obj::Pin(pin) = t.obj(i)
                && let Some(inst) = pin_inst(d, pin)
            {
                plan.insts.push(inst);
            }
            plan.nets.extend(t.net(i));
            continue;
        }
        if role.drives() {
            cur[ix] = t.net(i);
            to[ix] = t.net(i);
        }
        if cur[q] == to[q] {
            continue;
        }
        if odd[q] {
            return Err(Diagnostic::new(
                ODD_INVERTERS,
                format!(
                    "`{}` is behind an odd number of the inverters of the tree of clock {}; removing them would invert its clock",
                    obj_name(d, t.obj(i)),
                    t.meta().clocks.join(", ")
                ),
            ));
        }
        let Some(net) = to[q] else { continue };
        match t.obj(i) {
            Obj::Pin(pin) => plan.pins.push((pin, net)),
            Obj::Port(port) => plan.ports.push((port, net)),
            Obj::Point => {}
        }
    }
    Ok(plan)
}

/// The plan of removing the owned repeaters of every tree of `rec`.
///
/// # Errors
/// `CTR0201` when the record holds no live trees, `CTR0202` for a node behind an odd number
/// of removed inverters (the first in tree order).
pub fn plan(d: &Design, rec: &ClockTreeRecord) -> Result<RemovePlan, Diagnostic> {
    if !rec.is_live() {
        return Err(no_tree(rec));
    }
    let parts = craft_kernel::try_map(rec.trees(), |_, t| plan_tree(d, t))?;
    let mut out = RemovePlan::default();
    for p in parts {
        out.pins.extend(p.pins);
        out.ports.extend(p.ports);
        out.insts.extend(p.insts);
        out.nets.extend(p.nets);
    }
    out.insts.sort_unstable();
    out.insts.dedup();
    out.nets.sort_unstable();
    out.nets.dedup();
    if !out.nets.is_empty() {
        let gone = |n: NetId| out.nets.binary_search(&n).is_ok();
        out.segs = rows_on(d.segs.len(), |i| {
            d.segs.is_alive(SegId::new(i)) && gone(*d.segs.net.get(i))
        })?
        .into_iter()
        .map(SegId::new)
        .collect();
        out.vias = rows_on(d.vias.len(), |i| {
            d.vias.is_alive(ViaId::new(i)) && gone(*d.vias.net.get(i))
        })?
        .into_iter()
        .map(ViaId::new)
        .collect();
    }
    Ok(out)
}

/// The error of a command that needs live trees.
#[must_use]
pub fn no_tree(rec: &ClockTreeRecord) -> Diagnostic {
    let why = match rec.state() {
        State::Absent => "the design has no clock tree record; run cts.adopt".to_owned(),
        State::Live => "the clock tree record holds no tree".to_owned(),
        State::Dropped(_, m) => format!("{m}; run cts.adopt"),
    };
    Diagnostic::new(NO_TREE, why)
}

/// Applies `plan` in `txn` and leaves the record without trees (state `Absent`), keeping the
/// user data. The connections come first, then the instances, then the routing of the nets
/// that go, then the nets.
///
/// # Errors
/// A database error of an edit; the caller drops the transaction.
pub fn apply(
    txn: &mut Txn<'_>,
    rec: &ClockTreeRecord,
    plan: &RemovePlan,
) -> Result<(), Diagnostic> {
    for &(pin, net) in &plan.pins {
        txn.connect(pin, Some(net))?;
    }
    for &(port, net) in &plan.ports {
        txn.connect_port(port, Some(net))?;
    }
    for &i in &plan.insts {
        txn.delete_inst(i)?;
    }
    for &s in &plan.segs {
        txn.delete_seg(s)?;
    }
    for &v in &plan.vias {
        txn.delete_via(v)?;
    }
    txn.delete_nets(&plan.nets)?;
    txn.set_extension(std::sync::Arc::new(rec.without_trees(State::Absent)))?;
    Ok(())
}
