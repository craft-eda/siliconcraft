//! The transaction hook of the record: every commit that touches a clock tree brings the
//! record up to date before it is published.
//!
//! The operations of the commit name the trees they touch, by the record's index: a pin
//! connected to or from a net a tree drives, a pin, cell or port of a node resized, moved or
//! deleted, an I/O pin of a port node shaped, placed or deleted (a port node sits at its
//! first live I/O pin; a new one is unplaced at the origin, where a port without pins sits),
//! a net of a tree deleted or tied. Each touched tree is traced again on the design after the
//! commit, in parallel, one task per tree; the pins on a net come from the record
//! (the loads of a net a tree drives are its nodes) and from the connections of the commit,
//! so no pass over the design is made. A bulk transaction, a new library set, a new top
//! module and a bulk placement retrace every tree; a bulk netlist edit reads the pin table
//! once.
//!
//! The trace absorbs resizes (a repeater stays a repeater; buffer and inverter swap roles),
//! repeaters added or taken out, moves of every node, and sinks that come or go. It keeps the
//! routing rule, detour and owned flag of every node that stays. A tree traced again has no
//! Steiner points: the planned topology of its nets is the star from each driver.
//!
//! Edits it cannot express drop the trees, keep the user data and return the note
//! `CTR0101` naming the cell: a gate that comes or goes (a cell that is not a repeater put on
//! or taken off a clock net), a root that no longer drives a net, a trace that reaches a net
//! twice, or trees that meet (one pin or net in two trees after the traces, refused when the
//! record is made again). A sink that moves from one tree to another is absorbed: both trees
//! are touched and traced again.
//!
//! Cost: the binary searches of each operation, plus the nodes of the touched trees. Memory:
//! per task the nodes of its tree.

use std::sync::Arc;

use sc_core::id::{InstId, NetId, PinId};
use sc_core::names::NameLookup;
use sc_db::{Absorbed, CommitCx, Design, Op};

use crate::netlist::{View, inst_pins, net_name, obj_name, pin_inst, pin_live, pin_net};
use crate::record::{ClockTreeRecord, DropReason, NONE, Obj, Role, State, Tree};
use crate::trace::{AllLoads, Keep, Loads, TraceError, trace};

/// The pins on a net after the commit, from the record and the commit's connections.
struct EditLoads<'a> {
    rec: &'a ClockTreeRecord,
    before: &'a Design,
    after: &'a Design,
    /// (net, pin) of every `connect` to a net, sorted.
    connects: Vec<(u32, PinId)>,
}

/// The pins of the children of node `i`, through Steiner points.
fn node_pins(t: &Tree, i: u32, out: &mut Vec<PinId>) {
    for c in t.children(i) {
        match t.obj(c) {
            Obj::Pin(p) => out.push(p),
            Obj::Point => node_pins(t, c, out),
            Obj::Port(_) => {}
        }
    }
}

impl Loads for EditLoads<'_> {
    fn pins(&self, net: NetId, out: &mut Vec<PinId>) {
        if let Some(r) = self.rec.driver_of(net)
            && let Some(t) = self.rec.tree(r.tree)
        {
            node_pins(t, r.node, out);
        } else if net.raw() < self.before.nets.len() {
            // A net that existed and that no tree drove: its pins are not in the record. It is
            // reached only when a repeater of a tree is put on a net that was there before,
            // which no clock tree edit does; read the pin table for it.
            let d = self.after;
            out.extend(
                (0..d.pins.len())
                    .map(PinId::new)
                    .filter(|&p| pin_net(d, p) == Some(net)),
            );
        }
        let k = net.raw();
        let lo = self.connects.partition_point(|e| e.0 < k);
        out.extend(
            self.connects[lo..]
                .iter()
                .take_while(|e| e.0 == k)
                .map(|e| e.1),
        );
    }
}

/// The port of I/O pin `pin`, if it is a row of `d`.
fn io_port(d: &Design, pin: sc_core::id::IoPinId) -> Option<sc_core::id::PortId> {
    (pin.raw() < d.io_pins.len()).then(|| *d.io_pins.port.get(pin.raw()))
}

/// What the operations of a commit touch.
struct Touched {
    all: bool,
    trees: Vec<u32>,
    connects: Vec<(u32, PinId)>,
}

fn touched(rec: &ClockTreeRecord, cx: &CommitCx<'_>) -> Touched {
    let mut t = Touched {
        all: false,
        trees: Vec::new(),
        connects: Vec::new(),
    };
    let Some(ops) = cx.ops else {
        t.all = true;
        return t;
    };
    let obj = |o: Obj, trees: &mut Vec<u32>| {
        if let Some(r) = rec.find(o) {
            trees.push(r.tree);
        }
    };
    let net = |n: Option<NetId>, trees: &mut Vec<u32>| {
        if let Some(r) = n.and_then(|n| rec.driver_of(n)) {
            trees.push(r.tree);
        }
    };
    let inst = |d: &Design, i: InstId, trees: &mut Vec<u32>| {
        for p in inst_pins(d, i) {
            if let Some(r) = rec.find(Obj::Pin(p)) {
                trees.push(r.tree);
            }
        }
    };
    for op in ops {
        match op {
            Op::Connect {
                pin,
                inst: i,
                net: n,
                prev,
            } => {
                net(*n, &mut t.trees);
                net(*prev, &mut t.trees);
                obj(Obj::Pin(*pin), &mut t.trees);
                // A pin of a repeater that is not its node pin: its output.
                inst(cx.before, *i, &mut t.trees);
                if let Some(n) = n {
                    t.connects.push((n.raw(), *pin));
                }
            }
            Op::SetMaster { inst: i, .. } | Op::Place { inst: i, .. } => {
                inst(cx.after, *i, &mut t.trees);
            }
            Op::DeleteInst { inst: i, nets } => {
                inst(cx.before, *i, &mut t.trees);
                for n in nets {
                    net(Some(*n), &mut t.trees);
                }
            }
            Op::ConnectPort { port, net: n, prev } => {
                obj(Obj::Port(*port), &mut t.trees);
                net(*n, &mut t.trees);
                net(*prev, &mut t.trees);
            }
            Op::DeletePort { port, net: n, .. } => {
                obj(Obj::Port(*port), &mut t.trees);
                net(*n, &mut t.trees);
            }
            Op::SetNetConstant { net: n, .. } => net(Some(*n), &mut t.trees),
            // A port node sits at its first live I/O pin. A new I/O pin is unplaced at the
            // origin with no shape, where a port without pins sits too, so adding one moves
            // nothing until it is shaped or placed.
            Op::SetIoPinShape { pin, .. } | Op::PlaceIoPin { pin, .. } => {
                if let Some(p) = io_port(cx.after, *pin) {
                    obj(Obj::Port(p), &mut t.trees);
                }
            }
            Op::DeleteIoPin { pin } => {
                if let Some(p) = io_port(cx.before, *pin) {
                    obj(Obj::Port(p), &mut t.trees);
                }
            }
            Op::DeleteNets { nets } => {
                for n in nets {
                    net(Some(*n), &mut t.trees);
                }
            }
            Op::ReplacePlaceColumns { .. }
            | Op::SetLibs { .. }
            | Op::SetTop { .. }
            | Op::DeleteModules { .. }
            | Op::Bulk(_) => t.all = true,
            _ => {}
        }
    }
    t.trees.sort_unstable();
    t.trees.dedup();
    t.connects.sort_unstable();
    t.connects.dedup();
    t
}

/// The name of the cell of a pin, for notes.
fn cell_of(d: &Design, pin: PinId) -> String {
    pin_inst(d, pin)
        .filter(|i| i.raw() < d.insts.len())
        .map_or_else(
            || format!("{pin}"),
            |i| d.name(*d.insts.name.get(i.raw())).to_owned(),
        )
}

/// The gate input pins of a tree, sorted.
fn gates_of(t: &Tree) -> Vec<PinId> {
    let mut g: Vec<PinId> = (0..t.len())
        .filter(|&i| t.role(i) == Role::Gate)
        .filter_map(|i| match t.obj(i) {
            Obj::Pin(p) => Some(p),
            _ => None,
        })
        .collect();
    g.sort_unstable();
    g
}

/// Traces tree `ti` again: the new tree, or the reason and message of the drop of the record.
fn retrace(
    rec: &ClockTreeRecord,
    ti: u32,
    v: &View<'_>,
    loads: &dyn Loads,
) -> Result<Tree, (DropReason, String)> {
    let d = v.d;
    let Some(old) = rec.tree(ti) else {
        return Err((
            DropReason::NotATree,
            format!("tree {ti} is not in the record"),
        ));
    };
    let clocks = old.meta().clocks.join(", ");
    let root = old.root();
    let net = match root {
        Obj::Pin(p) => pin_live(d, p)
            .then(|| v.master_pin(p))
            .flatten()
            .filter(|(m, ix, _)| m.pins[*ix].direction == sc_db::library::PinDirection::Output)
            .and_then(|_| pin_net(d, p)),
        Obj::Port(p) => (p.raw() < d.ports.len() && d.ports.is_alive(p))
            .then(|| d.ports.net_of(p))
            .flatten()
            .filter(|n| n.raw() < d.nets.len() && d.nets.is_alive(*n)),
        Obj::Point => None,
    };
    let Some(net) = net else {
        return Err((
            DropReason::Edit,
            format!(
                "the root `{}` of the tree of clock {clocks} no longer drives a net",
                obj_name(d, root)
            ),
        ));
    };
    let traced = trace(v, loads, old.meta().clone(), root, net, &Keep::of(old)).map_err(|e| {
        let why = match e {
            TraceError::Loop(..) => DropReason::Edit,
            TraceError::Tree(_) => DropReason::NotATree,
        };
        (why, e.diagnostic(d, &old.meta().clocks).message.clone())
    })?;
    let t = traced.tree;
    // Gates come and go only with an edit the record cannot follow.
    let (was, now) = (gates_of(old), gates_of(&t));
    if was != now {
        if let Some(p) = now.iter().find(|p| was.binary_search(p).is_err()) {
            let on = pin_net(d, *p).map_or_else(String::new, |n| net_name(d, n));
            return Err((
                DropReason::Edit,
                format!(
                    "cell `{}`, which is not a buffer or an inverter, is now on clock net `{on}` of clock {clocks}",
                    cell_of(d, *p)
                ),
            ));
        }
        if let Some(p) = was.iter().find(|p| now.binary_search(p).is_err()) {
            return Err((
                DropReason::Edit,
                format!("gate `{}` left the tree of clock {clocks}", cell_of(d, *p)),
            ));
        }
    }
    Ok(t)
}

/// The record with its trees dropped for `msg`, and the note.
fn dropped(rec: &ClockTreeRecord, why: DropReason, msg: &str) -> Absorbed {
    let r = rec.without_trees(State::Dropped(
        why,
        format!("the clock tree record was dropped: {msg}"),
    ));
    let notes = r.drop_note().into_iter().collect();
    Absorbed::Replace(Arc::new(r), notes)
}

/// The hook: see the module documentation.
pub(crate) fn absorb(rec: &ClockTreeRecord, cx: &CommitCx<'_>) -> Absorbed {
    if !rec.is_live() || rec.trees().is_empty() {
        return Absorbed::Keep;
    }
    let mut t = touched(rec, cx);
    if !t.all && t.trees.is_empty() {
        return Absorbed::Keep;
    }
    if t.all {
        t.trees = (0..u32::try_from(rec.trees().len()).unwrap_or(NONE)).collect();
    }
    let roots: Vec<u64> = rec.trees().iter().filter_map(|t| t.root().key()).collect();
    let Some(view) = View::new(cx.after, roots) else {
        return dropped(rec, DropReason::NoLibrary, "the design has no library set");
    };
    let all_loads;
    let edit_loads;
    let loads: &dyn Loads = if cx.ops.is_none() {
        match AllLoads::build(cx.after) {
            Ok(l) => {
                all_loads = l;
                &all_loads
            }
            Err(e) => return dropped(rec, DropReason::Kernel, &e.message),
        }
    } else {
        edit_loads = EditLoads {
            rec,
            before: cx.before,
            after: cx.after,
            connects: std::mem::take(&mut t.connects),
        };
        &edit_loads
    };
    let out = sc_kernel::try_map(&t.trees, |_, &ti| Ok(retrace(rec, ti, &view, loads)));
    let out = match out {
        Ok(o) => o,
        Err(e) => return dropped(rec, DropReason::Kernel, &e.message),
    };
    let mut trees: Vec<Arc<Tree>> = rec.trees().to_vec();
    for (&ti, r) in t.trees.iter().zip(out) {
        match r {
            Ok(tree) => trees[ti as usize] = Arc::new(tree),
            Err((why, msg)) => return dropped(rec, why, &msg),
        }
    }
    match rec.replace_trees(trees) {
        Ok(r) if r == *rec => Absorbed::Keep,
        Ok(r) => Absorbed::Replace(Arc::new(r), Vec::new()),
        Err(e) => dropped(rec, DropReason::Edit, &format!("the trees {e}")),
    }
}
