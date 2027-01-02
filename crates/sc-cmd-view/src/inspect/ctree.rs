//! The clock tree nodes as objects: the second source of `design.find`, next to the name index.
//!
//! A node has no name of its own, and its place is in a tree of the clock tree record
//! (`sc_ctree::ClockTreeRecord`), so it is not in the name index. It is asked for by a reference,
//! `ctree:<tree>` for a tree (its root) or `ctree:<tree>/<node>`, and `design.find` lists the nodes
//! of one tree (`under`: `ctree:<tree>`) in the order of the record: breadth-first from the root,
//! a parent before its children, the children of a node in the order of their objects. The nodes of
//! a tree are one run of that order, so a page is a slice of it and costs the page; the cursor is
//! the reference of the last node. The walk puts its matches in the same sinks as the name index
//! (`find.rs`) and the item is the same item, so the budget, the page logic and the codes are shared.
//!
//! The fields of a node (`model.rs`) come from the record and the design; the arrivals of the
//! timer are not here, they are asked from `timing.clock_latency` for the pins of a page.

use craft_core::names::NameLookup;
use craft_db::{Design, MasterRef};
use sc_ctree::record::{Role, Tree};
use sc_ctree::{ClockTreeRecord, Obj};

use super::find::Sink;
use super::model::ref_text;
use super::{Error, Kind, invalid, not_found};

/// The key byte of a node in the keys of the sinks of the walk (`find.rs`): after the five kinds of the
/// name index.
pub(super) const KEY: u8 = b'5';

/// The tree and the node of the text after `ctree:`: `0` (the root of tree 0) or `0/17`.
///
/// # Errors
/// `InvalidParams` when it is not one or two numbers.
pub(super) fn parse(name: &str) -> Result<(u32, Option<u32>), Error> {
    let bad = || invalid("a ctree reference is `ctree:<tree>` or `ctree:<tree>/<node>`");
    let (t, n) = match craft_core::hier_name::split_pin(name) {
        Some((t, n)) => (t, Some(n)),
        None => (name, None),
    };
    let tree = t.parse::<u32>().map_err(|_| bad())?;
    let node = n.map(|n| n.parse::<u32>().map_err(|_| bad())).transpose()?;
    Ok((tree, node))
}

/// The text of a node after `ctree:`.
#[must_use]
pub(super) fn name(tree: u32, node: u32) -> String {
    craft_core::hier_name::object_parts(&tree.to_string(), &node.to_string()).concat()
}

/// The live clock tree record of the design.
///
/// # Errors
/// `NotFound` when there is none.
pub(super) fn record(d: &Design) -> Result<&ClockTreeRecord, Error> {
    ClockTreeRecord::of(d)
        .filter(|r| r.is_live())
        .ok_or_else(|| not_found("the design has no live clock tree record"))
}

/// Tree `tree` of the record.
///
/// # Errors
/// `NotFound` when there is none.
pub(super) fn tree_of(rec: &ClockTreeRecord, tree: u32) -> Result<&Tree, Error> {
    rec.tree(tree).map(AsRef::as_ref).ok_or_else(|| {
        not_found(&format!(
            "the record has {} trees, no tree {tree}",
            rec.trees().len()
        ))
    })
}

/// Node `node` of `t`.
///
/// # Errors
/// `NotFound` when it is past the last node.
pub(super) fn check(t: &Tree, tree: u32, node: u32) -> Result<(), Error> {
    if node >= t.len() {
        return Err(not_found(&format!(
            "tree {tree} has {} nodes, no node {node}",
            t.len()
        )));
    }
    Ok(())
}

/// The level of a node: the repeaters and gates from the root to it, itself included. A walk up
/// the parents, so the cost is the depth.
#[must_use]
pub(super) fn level(t: &Tree, node: u32) -> u32 {
    let mut n = 0;
    let mut at = node;
    while let Some(p) = t.parent(at) {
        n += u32::from(matches!(
            t.role(at),
            Role::Buffer | Role::Inverter | Role::Gate
        ));
        at = p;
    }
    n
}

/// The nodes from the root to `node`, the root first and the node last: a walk up, so the cost is
/// the depth of the node.
#[must_use]
pub(super) fn path_to_root(t: &Tree, node: u32) -> Vec<u32> {
    let mut out = vec![node];
    let mut at = node;
    while let Some(p) = t.parent(at) {
        out.push(p);
        at = p;
    }
    out.reverse();
    out
}

/// The master of the instance of a pin, when it has a library master.
#[must_use]
pub fn cell_of(d: &Design, obj: Obj) -> Option<String> {
    let Obj::Pin(p) = obj else {
        return None;
    };
    let inst = d.pins.inst.get(p.raw()).raw();
    let MasterRef::LibCell(c) = *d.insts.master.get(inst) else {
        return None;
    };
    let libs = d.libs.as_ref()?;
    (c.raw() < libs.cell_count()).then(|| libs.master(c).name.clone())
}

/// The pin of the clock-gating cell of a node that the library marks with `which` (its enable or
/// test enable attribute), and the net on it: `(pin name, net name or none)`. None for a node
/// whose cell is not a clock-gating cell.
fn gate_pin(
    d: &Design,
    obj: Obj,
    which: fn(&craft_db::library::ClockGate) -> Option<u16>,
) -> Option<(String, Option<String>)> {
    let Obj::Pin(p) = obj else { return None };
    let inst = *d.pins.inst.get(p.raw());
    let MasterRef::LibCell(c) = *d.insts.master.get(inst.raw()) else {
        return None;
    };
    let libs = d.libs.as_ref()?;
    if c.raw() >= libs.cell_count() {
        return None;
    }
    let master = libs.master(c);
    let gate = master.seq.as_ref()?.clock_gate?;
    let name = &master.pins.get(usize::from(which(&gate)?))?.name;
    let pin = d
        .pins_of(inst)
        .into_iter()
        .find(|q| d.name(*d.pins.port.get(q.raw())) == name.as_str())?;
    let net = d
        .pins
        .net
        .get(pin.raw())
        .map(|n| sc_ctree::netlist::net_name(d, n));
    Some((name.clone(), net))
}

/// The fields of node `node` of `t` (tree number `tree`) that `want` takes, in the order of the
/// field table; one that is not wanted is not computed (the level is a walk up the parents).
#[must_use]
pub(super) fn fields(
    d: &Design,
    t: &Tree,
    tree: u32,
    node: u32,
    want: &dyn Fn(&str) -> bool,
) -> Vec<(&'static str, String)> {
    let mut out: Vec<(&'static str, String)> = Vec::new();
    let mut put = |k: &'static str, v: &dyn Fn() -> Option<String>| {
        if want(k)
            && let Some(v) = v()
        {
            out.push((k, v));
        }
    };
    let obj = t.obj(node);
    let has_pin = obj != Obj::Point;
    put("tree", &|| Some(tree.to_string()));
    put("node", &|| Some(node.to_string()));
    put("parent", &|| t.parent(node).map(|p| p.to_string()));
    put("role", &|| Some(t.role(node).name().to_owned()));
    put("pin", &|| {
        has_pin.then(|| sc_ctree::netlist::obj_name(d, obj))
    });
    put("pin_ref", &|| {
        let kind = if matches!(obj, Obj::Port(_)) {
            Kind::Port
        } else {
            Kind::Pin
        };
        has_pin.then(|| ref_text(kind, &sc_ctree::netlist::obj_name(d, obj)))
    });
    put("cell", &|| cell_of(d, obj));
    put("x", &|| Some(t.at(node).x.to_string()));
    put("y", &|| Some(t.at(node).y.to_string()));
    put("level", &|| Some(level(t, node).to_string()));
    put("net", &|| {
        t.net(node).map(|n| sc_ctree::netlist::net_name(d, n))
    });
    put("wire", &|| Some(t.wire(node).to_string()));
    put("detour", &|| Some(t.detour(node).to_string()));
    put("children", &|| Some(t.children(node).len().to_string()));
    let enable = |g: &craft_db::library::ClockGate| Some(g.enable);
    let test = |g: &craft_db::library::ClockGate| g.test_pin;
    put("enable_pin", &|| gate_pin(d, obj, enable).map(|x| x.0));
    put("enable_net", &|| gate_pin(d, obj, enable).and_then(|x| x.1));
    put("test_pin", &|| gate_pin(d, obj, test).map(|x| x.0));
    put("test_net", &|| gate_pin(d, obj, test).and_then(|x| x.1));
    out
}

/// What the walk of the nodes of a tree is asked: where to start, how much to visit.
pub(super) struct Walk {
    /// The tree.
    pub tree: u32,
    /// The first node to visit.
    pub from: u32,
    /// The most nodes the request may visit.
    pub budget: u64,
}

/// The nodes of the tree `w.tree` from `w.from` in record order, into `sink` (the same trait as the
/// walk of the name index: the key is [`KEY`] and the text after `ctree:`); the sink ends the walk.
/// Returns whether the budget cut the walk.
///
/// # Errors
/// `NotFound` for a tree that does not exist.
pub(super) fn walk(d: &Design, w: &Walk, sink: &mut dyn Sink) -> Result<bool, Error> {
    let t = tree_of(record(d)?, w.tree)?;
    let mut visited = 0u64;
    for node in w.from..t.len() {
        visited += 1;
        if visited > w.budget {
            return Ok(true);
        }
        let mut key = vec![KEY];
        key.extend_from_slice(name(w.tree, node).as_bytes());
        if !sink.push(Kind::CtreeNode, &key, node) {
            break;
        }
    }
    Ok(false)
}
