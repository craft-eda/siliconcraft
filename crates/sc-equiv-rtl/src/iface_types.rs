//! The types that names through an interface have.
//!
//! slang writes the body of instances with equal parameters once. A type declared in the body of
//! an interface (a `typedef`, IEEE 1800-2023 6.18, or a type parameter, 6.20.3) is an alias of
//! its own in each instance, so the type of a name through a later instance is a link
//! `<interface>.<type>` to an alias that is not in the file, and so is the link of a member of such
//! a struct to its field.
//!
//! [`resolve`] runs once when a file is read, after [`crate::iface_refs::resolve`]. For a name
//! through an interface it finds the instance that the name goes through: the last interface
//! instance on its path, or the instances that are connected to the interface port it starts at.
//! The body of the instance, or the link in its place, says which written body has its parameters
//! (25.3, 23.10), and the type of the declaration of the member in that body is the type of the
//! name. The name of the alias alone never decides, because bodies of one interface with other
//! parameters have types of other widths. From the type of the name follow the types of its
//! members and elements (7.2, 7.4).
//!
//! An alias that two names would give two declarations stays unresolved, and a type that stays
//! unresolved is `EQV0105` where a rule reads it.
//!
//! Cost: a few walks over the nodes, and for each such name a scan of the members of the
//! interface or of the struct.

use std::collections::BTreeMap;

use crate::ast::{Ast, Link, Node, NodeId, Value};
use crate::iface_refs::{body_of, is_interface, members};

/// The deepest nesting of array types [`unify`] follows.
const MAX_DEPTH: u32 = 64;

/// The aliases and fields that are not in the file, by address: the node that stands for each, or
/// `None` when two names disagree.
type Found = BTreeMap<u64, Option<NodeId>>;

fn note(found: &mut Found, l: &Link, id: NodeId) {
    if l.is_unresolved() {
        let e = found.entry(l.addr).or_insert(Some(id));
        if *e != Some(id) {
            *e = None;
        }
    }
}

/// The node a link names, written or found so far.
fn follow(found: &Found, l: &Link) -> Option<NodeId> {
    l.written()
        .or_else(|| found.get(&l.addr).copied().flatten())
}

/// The node that the member `key` of `n` holds or links to.
fn at(found: &Found, n: &Node, key: &str) -> Option<NodeId> {
    match n.get(key) {
        Some(Value::Node(id)) => Some(*id),
        Some(Value::Link(l)) => follow(found, l),
        _ => None,
    }
}

/// The type `id` without the aliases and type parameters around it.
fn plain(ast: &Ast, found: &Found, mut id: NodeId) -> Option<NodeId> {
    // A chain longer than the arena is a cycle.
    for _ in 0..ast.nodes().len() {
        let n = ast.inspect(id);
        id = match n.kind.as_str() {
            "TypeAlias" => at(found, n, "target")?,
            "TypeParameter" => at(found, n, "type")?,
            _ => return Some(id),
        };
    }
    None
}

/// The interface instances under the member `iface` of a connection.
fn connected(v: &Value, out: &mut Vec<NodeId>) {
    let Value::Obj(m) = v else { return };
    for (k, v) in m {
        match (k.as_str(), v) {
            ("instance", Value::Link(l)) => out.extend(l.written()),
            ("elements", Value::List(items)) => items.iter().for_each(|i| connected(i, out)),
            _ => {}
        }
    }
}

/// The interface instances connected to each interface port of the file.
fn port_instances(ast: &Ast) -> BTreeMap<NodeId, Vec<NodeId>> {
    let mut out: BTreeMap<NodeId, Vec<NodeId>> = BTreeMap::new();
    for n in ast.nodes().iter().filter(|n| n.kind == "Instance") {
        let Some(Value::List(conns)) = n.get("connections") else {
            continue;
        };
        for c in conns {
            let Value::Obj(m) = c else { continue };
            let get = |k: &str| m.iter().find(|(n, _)| n == k).map(|(_, v)| v);
            let port = match get("port") {
                Some(Value::Node(id)) => Some(*id),
                Some(Value::Link(l)) => l.written(),
                _ => None,
            };
            if let (Some(port), Some(iface)) = (port, get("iface")) {
                connected(iface, out.entry(port).or_default());
            }
        }
    }
    out
}

/// The bodies of the interface instances that the name `n` goes through last: one body for a
/// name over an instance, one for each instance connected to the port it starts at otherwise.
fn bodies(ast: &Ast, ports: &BTreeMap<NodeId, Vec<NodeId>>, n: &Node) -> Vec<NodeId> {
    let Some(Value::List(path)) = n.get("path") else {
        return Vec::new();
    };
    let step = |v: &Value| -> Option<(bool, NodeId)> {
        let Value::Obj(m) = v else { return None };
        let get = |k: &str| m.iter().find(|(n, _)| n == k).map(|(_, v)| v);
        match (get("symbolKind"), get("symbol")) {
            (Some(Value::Str(k)), Some(Value::Link(l))) if k == "InterfacePort" => {
                Some((true, l.written()?))
            }
            (Some(Value::Str(k)), Some(Value::Link(l))) if k == "Instance" => {
                Some((false, l.written()?))
            }
            _ => None,
        }
    };
    let body = |i: NodeId| body_of(ast, ast.inspect(i)).filter(|b| is_interface(ast, *b));
    let mut port = None;
    let mut last = None;
    for s in path {
        match step(s) {
            Some((true, p)) => port = Some(p),
            Some((false, i)) => last = body(i),
            None => {}
        }
    }
    if let Some(b) = last {
        return vec![b];
    }
    port.and_then(|p| ports.get(&p))
        .map(|l| l.iter().filter_map(|i| body(*i)).collect())
        .unwrap_or_default()
}

/// Notes the aliases that the type `ty` of an expression links to, from the type `decl` of the
/// declaration it names. Both are the same type of two instances of one body: a link of `ty` is
/// the type at its place in `decl`, and two arrays with one range have the elements in common.
fn unify(ast: &Ast, found: &mut Found, ty: Option<&Value>, decl: Option<&Value>, depth: u32) {
    let (Some(ty), Some(decl)) = (ty, decl) else {
        return;
    };
    let target = match decl {
        Value::Node(id) => Some(*id),
        Value::Link(l) => follow(found, l),
        _ => None,
    };
    let Some(target) = target else { return };
    match ty {
        Value::Link(l) => note(found, l, target),
        Value::Node(id) if depth < MAX_DEPTH => {
            let (a, b) = (ast.inspect(*id), ast.inspect(target));
            if a.kind == b.kind
                && matches!(
                    a.kind.as_str(),
                    "PackedArrayType" | "FixedSizeUnpackedArrayType"
                )
                && a.get("range") == b.get("range")
            {
                let (a, b) = (a.get("elementType"), b.get("elementType"));
                unify(ast, found, a, b, depth + 1);
            }
        }
        _ => {}
    }
}

/// Points the links to types and struct members of interface bodies that the file does not hold
/// at the declarations of the written body with the same parameters (see the module
/// documentation).
pub(crate) fn resolve(ast: &mut Ast) {
    let ports = port_instances(ast);
    let mut found = Found::new();
    for n in ast.nodes().iter().filter(|n| n.kind == "HierarchicalValue") {
        let Some(Value::Link(symbol)) = n.get("symbol") else {
            continue;
        };
        for body in bodies(ast, &ports, n) {
            let decl = members(ast.inspect(body)).find(|m| {
                let m = ast.inspect(*m);
                m.name == symbol.name && matches!(m.kind.as_str(), "Variable" | "Net")
            });
            if let Some(d) = decl {
                unify(
                    ast,
                    &mut found,
                    n.get("type"),
                    ast.inspect(d).get("type"),
                    0,
                );
            }
        }
    }
    if found.is_empty() {
        return;
    }
    // A node follows the one that holds it, so the last nodes are the innermost: the value of a
    // select is done before the select.
    for n in ast.nodes().iter().rev() {
        if !matches!(n.kind.as_str(), "MemberAccess" | "ElementSelect") {
            continue;
        }
        let of = at(&found, n, "value")
            .and_then(|v| at(&found, ast.inspect(v), "type"))
            .and_then(|t| plain(ast, &found, t));
        let Some(of) = of.map(|t| ast.inspect(t)) else {
            continue;
        };
        let decl = if n.kind == "ElementSelect" {
            of.get("elementType")
        } else {
            let Some(Value::Link(m)) = n.get("member") else {
                continue;
            };
            let field = members(of).find(|f| {
                let f = ast.inspect(*f);
                f.kind == "Field" && f.name == m.name
            });
            let Some(field) = field else { continue };
            note(&mut found, m, field);
            ast.inspect(field).get("type")
        };
        unify(ast, &mut found, n.get("type"), decl, 0);
    }
    for n in &mut ast.nodes {
        for (_, v) in &mut n.fields {
            point(v, &found);
        }
    }
}

fn point(v: &mut Value, found: &Found) {
    match v {
        Value::Link(l) if l.is_unresolved() => l.set_target(found.get(&l.addr).copied().flatten()),
        Value::List(items) => items.iter_mut().for_each(|i| point(i, found)),
        Value::Obj(items) => items.iter_mut().for_each(|(_, i)| point(i, found)),
        _ => {}
    }
}
