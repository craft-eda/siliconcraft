//! The only writer of the engine: it turns edits into operations of one transaction, after the
//! guard of the marked objects, and checks the result independently when asked.

use craft_api::diag::Diagnostic;
use craft_core::geom::{Orient, Point};
use craft_core::id::InstId;
use craft_db::dont_touch::DontTouch;
use craft_db::{InstOrigin, LibSet, MasterRef, PlaceStatus, Txn};

use super::family::{CloneEdit, Edit, Unbuffer};
use crate::guard::{Fix, Guard};
use crate::names::Names;
use crate::plan::{BufferPlan, ResizePlan};
use crate::segment::Hier;
use crate::swap::SwapPlan;

/// What [`apply`] needs besides the edits.
pub struct ApplyCx<'a> {
    /// The libraries of the design.
    pub libs: &'a LibSet,
    /// The names of the new objects, scanned for every module a plan puts something in.
    pub names: Names,
    /// The filter of the marked objects.
    pub guard: Guard<'a>,
    /// The marked objects the guard filters by.
    pub marks: &'a DontTouch,
    /// The hierarchy index the self-check reads.
    pub hier: &'a Hier<'a>,
    /// The origin of the buffers the edits insert.
    pub origin: InstOrigin,
    /// Whether the new buffers are committed `Placed` at their places in the same transaction.
    pub place: bool,
    /// Whether the independent check of the edit runs (`run.self_check`).
    pub check: bool,
    /// The clock nets and the objects the constraints name: a buffer that touches one stays.
    pub remove_guard: &'a crate::remove::Guard,
}

/// No net of a pass has routing: the passes run on the placement.
static ROUTED: std::sync::LazyLock<std::collections::BTreeSet<craft_core::id::NetId>> =
    std::sync::LazyLock::new(std::collections::BTreeSet::new);

/// What an application made.
#[derive(Clone, Debug, Default)]
pub struct Applied {
    /// The new buffers with their places, in creation order.
    pub buffers: Vec<(InstId, Point)>,
    /// The resizes made.
    pub resizes: Vec<ResizePlan>,
    /// The swaps made.
    pub swaps: Vec<SwapPlan>,
    /// The insert plans made.
    pub inserts: usize,
    /// The buffers taken out.
    pub removed: Vec<InstId>,
    /// The indices of the edits the guard left out because they touch a marked object.
    pub left_out: Vec<usize>,
}

/// Whether the guard lets `e` be made: no marked object is touched. A swap changes the nets of
/// two pins of the instance and so the instance too.
pub fn free(guard: &mut Guard<'_>, e: &Edit) -> bool {
    match e {
        Edit::Insert(p) => guard.plans(std::slice::from_ref(p), Fix::Buffer).len() == 1,
        Edit::Resize(r) => guard.resizes(std::slice::from_ref(r)).len() == 1,
        Edit::Unbuffer(u) => {
            guard.inst_free(u.inst, Fix::Remove)
                & guard.net_free(u.input, Fix::Remove)
                & guard.net_free(u.output, Fix::Remove)
        }
        Edit::Clone(c) => {
            let mut ok = guard.inst_free(c.inst, Fix::Buffer) & guard.net_free(c.net, Fix::Buffer);
            for &i in &c.load_insts {
                ok &= guard.inst_free(i, Fix::Buffer);
            }
            ok
        }
        Edit::Swap(s) => {
            guard.inst_free(s.inst, Fix::Swap)
                & guard.net_free(s.net_a, Fix::Swap)
                & guard.net_free(s.net_b, Fix::Swap)
        }
    }
}

/// The modules whose names the plans of `edits` use.
#[must_use]
pub fn modules_of(edits: &[Edit]) -> Vec<craft_core::id::ModuleId> {
    edits
        .iter()
        .filter_map(|e| match e {
            Edit::Insert(p) => Some(p.nets.clone().into_iter()),
            Edit::Clone(c) => Some(vec![c.module].into_iter()),
            _ => None,
        })
        .flatten()
        .collect()
}

/// Makes `edits` in `txn`: the inserts in net order, then the resizes by instance, then the
/// swaps by pin. An edit that touches a marked object is left out and recorded by the guard.
/// The caller commits, or drops the transaction on `Err`.
///
/// # Errors
/// The errors of the plans (`OPT0025` to `OPT0027`), of the database and of the self-check
/// (`OPT0004`).
pub fn apply(
    txn: &mut Txn<'_>,
    cx: &mut ApplyCx<'_>,
    edits: &[Edit],
) -> Result<Applied, Diagnostic> {
    let mut plans: Vec<BufferPlan> = Vec::new();
    let mut resizes: Vec<ResizePlan> = Vec::new();
    let mut swaps: Vec<SwapPlan> = Vec::new();
    let mut left_out: Vec<usize> = Vec::new();
    let mut unbuffers: Vec<Unbuffer> = Vec::new();
    let mut clones: Vec<CloneEdit> = Vec::new();
    for (i, e) in edits.iter().enumerate() {
        let free = free(&mut cx.guard, e);
        if free {
            match e {
                Edit::Insert(p) => plans.push(p.clone()),
                Edit::Resize(r) => resizes.push(*r),
                Edit::Swap(s) => swaps.push(*s),
                Edit::Unbuffer(u) => unbuffers.push(*u),
                Edit::Clone(c) => clones.push(c.clone()),
            }
        }
        if !free {
            left_out.push(i);
        }
    }
    plans.sort_by_key(|p| p.net);
    resizes.sort_by_key(|r| r.inst);
    swaps.sort_by_key(|s| s.pin_a);
    let made = crate::edit::apply(
        txn,
        cx.libs,
        &mut cx.names,
        &plans,
        &resizes,
        cx.origin,
        cx.marks,
    )?;
    let mut made = made;
    for c in &clones {
        let inst = make_clone(txn, cx, c)?;
        made.buffers.push((inst, c.at));
    }
    if cx.place {
        for &(inst, at) in &made.buffers {
            txn.place(inst, at, Orient::N, PlaceStatus::Placed)?;
        }
    }
    // The pins of a swap trade their nets. The independent check reads the swap from the
    // operation log (the same instance, symmetric pins by the Liberty function).
    for sw in &swaps {
        txn.connect(sw.pin_a, Some(sw.net_b))?;
        txn.connect(sw.pin_b, Some(sw.net_a))?;
    }
    // The removal of a buffer: its loads join the input net, the instance goes, and its net
    // stays with no pin (the timer numbers the nets again when one is deleted in the middle).
    let mut removed: Vec<InstId> = Vec::new();
    let scope = crate::remove::Scope::All(cx.remove_guard);
    for u in &unbuffers {
        let g = crate::remove::group_with(cx.hier, &[u.inst], &ROUTED, scope, InstOrigin::Repair);
        let r: Vec<_> = (0..g.trees()).map(|k| g.tree(k)).collect();
        let plan = g.finish(r);
        if plan.trees.is_empty() {
            left_out.push(
                edits
                    .iter()
                    .position(|e| matches!(e, Edit::Unbuffer(x) if x.inst == u.inst))
                    .unwrap_or(0),
            );
            continue;
        }
        crate::remove::apply_cells(txn, &plan)?;
        if cx.check {
            crate::remove::verify_cells(cx.hier, txn, scope)?;
        }
        removed.extend(plan.trees.iter().flat_map(|t| t.insts.iter().copied()));
    }
    if cx.check && unbuffers.is_empty() && clones.is_empty() {
        crate::verify::verify(cx.hier, txn)?;
    }
    debug_assert!(resizes.iter().all(|r| {
        matches!(txn.design().insts.master.get(r.inst.raw()), MasterRef::LibCell(c) if *c == r.to)
    }));
    Ok(Applied {
        buffers: made.buffers,
        resizes,
        swaps,
        inserts: plans.len(),
        removed,
        left_out,
    })
}

/// Makes the copy of a gate: a new instance of the cell of the edit with the input pins on the
/// nets of the gate's, its output on a new net, and the loads of the edit on that net. The
/// independent check (`run.self_check`) is that the new net has the one driver and exactly the
/// loads of the edit, and that every input of the copy reads the net of the gate's input.
fn make_clone(
    txn: &mut Txn<'_>,
    cx: &mut ApplyCx<'_>,
    c: &CloneEdit,
) -> Result<InstId, Diagnostic> {
    crate::guard::refuse_block_instance(txn.design(), c.inst, "clones")?;
    let master = cx.libs.master(c.cell);
    let pins: Vec<(String, Option<craft_core::id::NetId>)> = txn
        .design()
        .pins_of(c.inst)
        .into_iter()
        .map(|p| {
            let d = txn.design();
            (
                txn.name(*d.pins.port.get(p.raw())).to_owned(),
                *d.pins.net.get(p.raw()),
            )
        })
        .collect();
    let dir = |name: &str| {
        master
            .pins
            .iter()
            .find(|p| p.name == name)
            .map(|p| p.direction)
    };
    let name = cx.names.inst(c.module)?;
    let net_name = cx.names.net(c.module)?;
    let out_net = txn.add_net(craft_db::ROOT_SCOPE, &net_name, c.module)?;
    let inst = txn.add_inst(
        craft_db::ROOT_SCOPE,
        &name,
        c.module,
        MasterRef::LibCell(c.cell),
    )?;
    txn.set_inst_origin(inst, cx.origin)?;
    for (pin_name, net) in &pins {
        let Some(d) = dir(pin_name) else { continue };
        let p = txn.add_pin(inst, pin_name)?;
        if d == craft_db::library::PinDirection::Output {
            txn.connect(p, Some(out_net))?;
        } else {
            txn.connect(p, *net)?;
        }
    }
    for &l in &c.moved {
        txn.connect(l, Some(out_net))?;
    }
    if cx.check {
        // The independent check: the copy has one output, on the new net, with exactly the
        // moved loads; every input of the copy reads the net of the same pin of the gate; and
        // every moved load is a pin of the module of the new net.
        let d = txn.design();
        let on_net: Vec<craft_core::id::PinId> = d
            .pins_of(inst)
            .into_iter()
            .filter(|&p| *d.pins.net.get(p.raw()) == Some(out_net))
            .collect();
        let loads_ok = c.moved.iter().all(|&l| {
            *d.pins.net.get(l.raw()) == Some(out_net)
                && *d.insts.parent.get(d.pins.inst.get(l.raw()).raw()) == c.module
        });
        let inputs_ok = d.pins_of(inst).into_iter().all(|p| {
            let name = d.pins.port.get(p.raw());
            *d.pins.net.get(p.raw()) == Some(out_net)
                || pins
                    .iter()
                    .any(|(n, net)| txn.name(*name) == n && *net == *d.pins.net.get(p.raw()))
        });
        // The rule of `verify` (`drivers_of`) for the net the edit touches: every pin on it has a
        // known direction (`Hier::pin_drives`) and no bidirectional port is on it, else its
        // drivers cannot be named.
        let bad_pin = cx
            .hier
            .pins_of(c.net)
            .iter()
            .find(|&&p| cx.hier.pin_drives(d, p).is_none());
        let bad_port = cx
            .hier
            .ports_of(c.net)
            .iter()
            .any(|&q| *d.ports.dir.get(q.raw()) == craft_db::PortDir::Inout);
        if bad_pin.is_some() || bad_port {
            let what = bad_pin.map_or_else(
                || "a bidirectional port".to_owned(),
                |&p| format!("pin {}", txn.name(*d.pins.port.get(p.raw()))),
            );
            return Err(Diagnostic::new(
                crate::codes::SELF_CHECK,
                format!(
                    "self-check (c) of the clone failed: {what} on the net of the gate has no known direction or is bidirectional"
                ),
            ));
        }
        if on_net.len() != 1 || !loads_ok || !inputs_ok {
            return Err(Diagnostic::new(
                crate::codes::SELF_CHECK,
                "self-check of a clone failed: the copy has not one output on its new net, a moved load is not on it, or an input is on another net than the gate's",
            ));
        }
    }
    Ok(inst)
}
