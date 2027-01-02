//! Applying buffer and resize plans to a transaction.
//!
//! An edit uses single `Txn` operations only: `add_net`, `add_inst`, `add_pin`, `connect` and
//! `set_master`. It never uses `bulk` (the operation log would not list the edit). A module
//! keeps its interface except for a punched port (`add_port`, `connect_port` to a new net, and
//! the pin of the one instance): an old port stays bound to the net it was bound to, and a new
//! net lives in one module only. The pattern is that of the stage `ties`.
//! [`crate::verify::verify`] checks the result without reading the plans.

use std::collections::BTreeMap;

use craft_api::diag::Diagnostic;
use craft_core::geom::Point;
use craft_core::id::{InstId, ModuleId, NetId};
use craft_db::dont_touch::DontTouch;
use craft_db::library::{FnVar, Function, Master, PinDirection};
use craft_db::{Design, InstOrigin, LibSet, MasterRef, PortDir, Txn};
use sc_synth::is_buffer;

use crate::codes::{BAD_PLAN, DONT_TOUCH_EDIT, PLAN_NOT_A_BUFFER};
use crate::names::Names;
use crate::plan::{BufferPlan, NetRef, ResizePlan};

/// What an edit made.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Applied {
    /// The new buffers with their positions in the overlay, in creation order.
    pub buffers: Vec<(InstId, Point)>,
    /// The new nets, in creation order.
    pub nets: Vec<NetId>,
    /// The number of pins that moved.
    pub moved: usize,
    /// The number of output ports that were bound to another net.
    pub ports_moved: usize,
    /// The number of instances that changed their cell.
    pub resized: usize,
}

/// The name of a new buffer of `module`: the next free `g<k>`, in the common parent scope of the
/// cells it serves when the design has a record. Those are the instances of `module` that a pin
/// of `moves` belongs to, each mapped to its nearest recorded scope, and the scope is their
/// lowest common ancestor, so it does not depend on the order of the moves. The driver of the
/// net would be the cell to follow, but finding it reads every pin of the design (no index from
/// a net to its pins), while the sinks that move are in the plan; they lie in the scope of their
/// driver but for the nets that cross a scope. A plan with no such pin gives a bare name in the
/// top scope.
fn buffer_scope(
    d: &craft_db::Design,
    module: ModuleId,
    moves: &[crate::plan::PinMove],
) -> craft_core::id::ScopeId {
    craft_db::common_scope(
        d,
        moves
            .iter()
            .map(|m| *d.pins.inst.get(m.pin.raw()))
            .filter(|&i| *d.insts.parent.get(i.raw()) == module)
            .map(|i| *d.insts.scope.get(i.raw())),
    )
}

/// The names of the input and output pin of a buffer, `None` when `m` is no buffer.
#[must_use]
pub fn buffer_pins(m: &Master) -> Option<(&str, &str)> {
    // A plain buffer: the function of a buffer, exactly one input and one output pin of signal
    // use, no three-state condition and no sequential behaviour.
    let signal = |p: &&craft_db::library::MasterPin| p.use_ == craft_db::library::PinUse::Signal;
    if !is_buffer(m)
        || m.seq.is_some()
        || m.pins.iter().filter(signal).count() != 2
        || m.pins.iter().any(|p| p.three_state.is_some())
    {
        return None;
    }
    let out = m
        .pins
        .iter()
        .find(|p| p.direction == PinDirection::Output)?;
    let Some(Function::TruthTable { vars, .. }) = &out.function else {
        return None;
    };
    let [FnVar::Pin(i)] = vars.as_slice() else {
        return None;
    };
    let input = m.pins.get(usize::from(*i))?;
    Some((input.name.as_str(), out.name.as_str()))
}

#[allow(
    clippy::needless_pass_by_value,
    reason = "callers hand over a built message"
)]
fn bad_plan(why: String) -> Diagnostic {
    Diagnostic::new(BAD_PLAN, format!("the edit plan is malformed: {why}"))
}

fn check_dont_touch(
    txn: &Txn<'_>,
    plans: &[BufferPlan],
    resizes: &[ResizePlan],
    dt: &DontTouch,
) -> Result<(), Diagnostic> {
    if dt.is_empty() {
        return Ok(());
    }
    let d = txn.design();
    let hit = plans
        .iter()
        .flat_map(|p| crate::guard::plan_hits(d, dt, p))
        .chain(
            resizes
                .iter()
                .filter_map(|r| crate::guard::resize_hit(dt, r)),
        )
        .next();
    match hit {
        None => Ok(()),
        Some(o) => {
            let (kind, name) = match o {
                crate::guard::Object::Inst(i) => ("instance", d.inst_name(i)),
                crate::guard::Object::Net(n) => ("net", d.net_name(n)),
            };
            Err(Diagnostic::new(
                DONT_TOUCH_EDIT,
                format!("the edit plan changes the dont_touch {kind} `{name}`"),
            ))
        }
    }
}

/// The punched ports of `plan`: the port and its net, and the pin of the instance and its net.
/// `nets` are the new nets of the plan, `net_names` their names.
fn punch_ports(
    txn: &mut Txn<'_>,
    plan: &BufferPlan,
    nets: &[NetId],
    net_names: &[String],
) -> Result<(), Diagnostic> {
    for p in &plan.punches {
        let (Some(name), Some(&net), Some(&outer)) = (
            net_names.get(p.net as usize),
            nets.get(p.net as usize),
            nets.get(p.outer as usize),
        ) else {
            return Err(bad_plan(format!(
                "punch with nets {} and {} of a plan with {} new nets",
                p.net,
                p.outer,
                plan.nets.len()
            )));
        };
        let dir = if p.input {
            PortDir::Input
        } else {
            PortDir::Output
        };
        let port = txn.add_port(p.module, name, None, dir)?;
        txn.connect_port(port, Some(net))?;
        let pin = txn.add_pin(p.inst, name)?;
        txn.connect(pin, Some(outer))?;
    }
    Ok(())
}

/// Applies `plans` and then `resizes` to `txn`, in the order given. Names come from `names`,
/// which must have been scanned for every module the plans put a net or a buffer in. Every new
/// buffer gets `origin`: `InstOrigin::Repair` for the design-rule steps, which may take it out
/// again, `InstOrigin::Netlist` for a caller that owns its cells otherwise (clock trees).
///
/// The caller drops the transaction on `Err`.
///
/// # Errors
/// `DB` codes when the database refuses an operation, `OPT0027` for a buffer that is no buffer,
/// `OPT0025` for a malformed plan (a new net out of range, an instance that has another cell
/// than the plan says, plans out of net order), `OPT0026` for a module whose names were not
/// scanned, `OPT0091` for a plan that changes an object of `dont_touch` (the callers filter
/// with [`crate::Guard`] first).
pub fn apply(
    txn: &mut Txn<'_>,
    libs: &LibSet,
    names: &mut Names,
    plans: &[BufferPlan],
    resizes: &[ResizePlan],
    origin: InstOrigin,
    dont_touch: &DontTouch,
) -> Result<Applied, Diagnostic> {
    check_dont_touch(txn, plans, resizes, dont_touch)?;
    let mut out = Applied::default();
    let mut last: Option<NetId> = None;
    for plan in plans {
        if let Some(n) = plan.net {
            if last.is_some_and(|l| n < l) {
                return Err(bad_plan(format!(
                    "plan of net {n} comes after the plan of net {}: plans go in net ID order",
                    last.map_or(0, NetId::raw)
                )));
            }
            last = Some(n);
        }
        let first_net = out.nets.len();
        let mut net_names: Vec<String> = Vec::with_capacity(plan.nets.len());
        for &m in &plan.nets {
            let name = names.net(m)?;
            out.nets.push(txn.add_net(craft_db::ROOT_SCOPE, &name, m)?);
            net_names.push(name);
        }
        let resolve = |r: NetRef| -> Result<NetId, Diagnostic> {
            match r {
                NetRef::Existing(n) => Ok(n),
                NetRef::New(k) => out
                    .nets
                    .get(first_net + k as usize)
                    .copied()
                    .filter(|_| (k as usize) < plan.nets.len())
                    .ok_or_else(|| {
                        bad_plan(format!(
                            "new net {k} of a plan with {} new nets",
                            plan.nets.len()
                        ))
                    }),
            }
        };
        punch_ports(txn, plan, &out.nets[first_net..], &net_names)?;
        let mut made = Vec::with_capacity(plan.buffers.len());
        let mut scope_cache: BTreeMap<ModuleId, craft_core::id::ScopeId> = BTreeMap::new();
        for b in &plan.buffers {
            let master = libs.master(b.cell);
            let Some((input, output)) = buffer_pins(master) else {
                return Err(Diagnostic::new(
                    PLAN_NOT_A_BUFFER,
                    format!(
                        "the plan puts `{}` in as a buffer, but it is not one",
                        master.name
                    ),
                ));
            };
            let (input, output) = (input.to_owned(), output.to_owned());
            let (in_net, out_net) = (resolve(b.input)?, resolve(b.output)?);
            let scope = *scope_cache
                .entry(b.module)
                .or_insert_with(|| buffer_scope(txn.design(), b.module, &plan.moves));
            let name = names.inst(b.module)?;
            let inst = txn.add_inst(scope, &name, b.module, MasterRef::LibCell(b.cell))?;
            txn.set_inst_origin(inst, origin)?;
            let pin_in = txn.add_pin(inst, &input)?;
            let pin_out = txn.add_pin(inst, &output)?;
            txn.connect(pin_in, Some(in_net))?;
            txn.connect(pin_out, Some(out_net))?;
            made.push((inst, b.at));
        }
        out.buffers.extend(made);
        let skip = usize::from(crate::hooks::skip_last_move());
        for m in &plan.moves[..plan.moves.len().saturating_sub(skip)] {
            let to = resolve(m.to)?;
            txn.connect(m.pin, Some(to))?;
            out.moved += 1;
        }
        for m in &plan.port_moves {
            let to = resolve(m.to)?;
            if *txn.design().ports.dir.get(m.port.raw()) != PortDir::Output
                || txn.design().top != Some(*txn.design().ports.module.get(m.port.raw()))
            {
                return Err(bad_plan(format!(
                    "port {} moves to another net but is no output port of the top module",
                    m.port
                )));
            }
            txn.connect_port(m.port, Some(to))?;
            out.ports_moved += 1;
        }
    }
    for r in resizes {
        crate::guard::refuse_block_instance(txn.design(), r.inst, "resizes")?;
        let now = txn.design().insts.master.get(r.inst.raw()).to_owned();
        if now != MasterRef::LibCell(r.from) {
            return Err(bad_plan(format!(
                "resize of instance {} expects cell {} but it has another",
                r.inst, r.from
            )));
        }
        txn.set_master(r.inst, MasterRef::LibCell(r.to))?;
        out.resized += 1;
    }
    Ok(out)
}

/// The input and output net of buffer `b`, by its Liberty function.
#[allow(
    clippy::many_single_char_names,
    reason = "a and z are the input and output net, b the buffer, c its cell, d the design"
)]
#[must_use]
pub fn buffer_nets(d: &Design, libs: &LibSet, b: InstId) -> Option<(NetId, NetId)> {
    let MasterRef::LibCell(c) = *d.insts.master.get(b.raw()) else {
        return None;
    };
    let (input, output) = buffer_pins(libs.master(c))?;
    let (mut a, mut z) = (None, None);
    for p in d.pins_of(b) {
        let name = craft_core::names::NameLookup::name(d, *d.pins.port.get(p.raw()));
        if name == input {
            a = *d.pins.net.get(p.raw());
        } else if name == output {
            z = *d.pins.net.get(p.raw());
        }
    }
    Some((a?, z?))
}
