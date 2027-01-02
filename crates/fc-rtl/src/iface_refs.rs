//! What a name through an interface refers to.
//!
//! slang writes the body of instances with equal parameters once, and links every reference to
//! the symbol of the instance it names. The symbols of the later instances are not in the file,
//! two ports of one module can reach one symbol, and one body serves instances of several modules,
//! so the link of a hierarchical name does not say which signal of the module it is. The member
//! `path` of the name does: the interface port or the interface instance it starts at, an index
//! for each dimension of an array, and the member (IEEE 1800-2023 23.6, 25.5).
//!
//! [`resolve`] runs once when a file is read. It gives each pair of an interface port element or
//! interface instance and a member one symbol, and points the `symbol` link of each name at it, so
//! every later walk that follows a link reads the right signal:
//!
//! - a member through an interface port is a node of its own for each port, element and member
//!   name, whatever is connected to it;
//! - a member of an interface instance is the node of the body for the first instance of that
//!   body in a module ([`Ifaces::owns_body`]), and a copy of that node for each other one. An
//!   instance inside an interface owns its body only if the file has no other instance of it,
//!   because the body around it can serve several modules.
//!
//! A name is resolved only in the body that declares the port or instance it starts at. Any other
//! name that goes through an interface or ends in one (an upward name, a name through a module
//! instance, an interface inside the interface of a port) gets a node that is no signal of any
//! module, so the mapping refuses it with `EQV0113`: slang's link would name a body that the
//! module may use for another instance. A parameter keeps its link, which is its value.
//!
//! Cost: a few walks over the nodes, and for each name through an interface instance a scan of
//! the members of the interface. The new nodes are at the end of the arena, in the order of the
//! names in the file.

use std::collections::{BTreeMap, BTreeSet};

use craft_api::diag::Diagnostic;

use crate::ast::{Ast, Node, NodeId, Value};
use crate::codes::EQV0104;

/// The symbols of the members that names through interfaces reach.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Ifaces {
    /// By the interface port or instance and the position of the element in each dimension of an
    /// array port (0 is the lowest index), the symbol of each member some name reaches.
    members: BTreeMap<(NodeId, Vec<u32>), BTreeMap<String, NodeId>>,
    /// The interface instances whose signals are the symbols of the body itself.
    owners: BTreeSet<NodeId>,
    /// The interface instances declared in an interface.
    nested: BTreeSet<NodeId>,
}

impl Ifaces {
    /// The symbol that names in the module use for the member `name` of the port element or
    /// instance, if any name reaches it.
    pub(crate) fn symbol(&self, base: NodeId, pos: &[u32], name: &str) -> Option<NodeId> {
        self.members
            .get(&(base, pos.to_vec()))
            .and_then(|m| m.get(name))
            .copied()
    }

    /// Whether the signals of the interface instance `inst` are the symbols of its body: the
    /// first instance of the body in its module.
    pub(crate) fn owns_body(&self, inst: NodeId) -> bool {
        self.owners.contains(&inst)
    }

    /// Whether the interface instance `inst` is declared in an interface.
    pub(crate) fn is_nested(&self, inst: NodeId) -> bool {
        self.nested.contains(&inst)
    }
}

/// One element of the member `path` of a name.
pub(crate) struct Step<'a> {
    pub(crate) kind: &'a str,
    name: &'a str,
    pub(crate) target: Option<NodeId>,
    index: Option<u32>,
    slice: bool,
}

/// The elements of the path `key` of a node or a connection.
///
/// # Errors
///
/// `EQV0104` for a path that is not in the form the serializer writes.
pub(crate) fn steps<'a>(v: Option<&'a Value>, owner: &str) -> Result<Vec<Step<'a>>, Diagnostic> {
    let bad = || {
        Diagnostic::new(
            EQV0104,
            format!("`{owner}` lacks the member `path` in the form the serializer writes"),
        )
    };
    let Some(Value::List(items)) = v else {
        return Err(bad());
    };
    items
        .iter()
        .map(|i| {
            let Value::Obj(m) = i else { return Err(bad()) };
            let get = |k: &str| m.iter().find(|(n, _)| n == k).map(|(_, v)| v);
            let (Some(Value::Str(kind)), Some(Value::Link(l))) = (get("symbolKind"), get("symbol"))
            else {
                return Err(bad());
            };
            let index = match get("index") {
                None => None,
                Some(Value::Num(n)) => Some(n.parse().map_err(|_| bad())?),
                Some(_) => return Err(bad()),
            };
            Ok(Step {
                kind,
                name: &l.name,
                target: l.written(),
                index,
                slice: get("first").is_some() || get("last").is_some(),
            })
        })
        .collect()
}

/// The body of an instance: written in it, or the link to the one of an earlier instance.
pub(crate) fn body_of(ast: &Ast, inst: &Node) -> Option<NodeId> {
    match inst.get("body") {
        Some(Value::Node(id)) => Some(*id),
        Some(Value::Link(l)) => l.written(),
        _ => None,
    }
    .filter(|b| ast.inspect(*b).kind == "InstanceBody")
}

/// Whether the instance body is that of an interface (25.3).
pub(crate) fn is_interface(ast: &Ast, body: NodeId) -> bool {
    matches!(ast.inspect(body).get("definition"), Some(Value::Link(l))
        if l.written().is_some_and(|d| matches!(
            ast.inspect(d).get("definitionKind"), Some(Value::Str(k)) if k == "Interface")))
}

pub(crate) fn members(n: &Node) -> impl Iterator<Item = NodeId> + '_ {
    let items: &[Value] = match n.get("members") {
        Some(Value::List(items)) => items,
        _ => &[],
    };
    items.iter().filter_map(|v| match v {
        Value::Node(id) => Some(*id),
        _ => None,
    })
}

/// The first instance of each interface body in each module, and the instances inside interfaces
/// (`nested`) that are the only ones of their body in the file.
fn owners(ast: &Ast, nested: &BTreeSet<NodeId>) -> BTreeSet<NodeId> {
    let mut count: BTreeMap<NodeId, u32> = BTreeMap::new();
    for n in ast.nodes().iter().filter(|n| n.kind == "Instance") {
        if let Some(b) = body_of(ast, n) {
            *count.entry(b).or_default() += 1;
        }
    }
    let mut out: BTreeSet<NodeId> = nested
        .iter()
        .copied()
        .filter(|i| body_of(ast, ast.inspect(*i)).is_some_and(|b| count.get(&b) == Some(&1)))
        .collect();
    for (i, n) in ast.nodes().iter().enumerate() {
        let id = NodeId(u32::try_from(i).unwrap_or(u32::MAX));
        if n.kind != "InstanceBody" || is_interface(ast, id) {
            continue;
        }
        let mut seen = BTreeSet::new();
        let mut stack: Vec<NodeId> = vec![id];
        while let Some(scope) = stack.pop() {
            for m in members(ast.inspect(scope)) {
                let mn = ast.inspect(m);
                match mn.kind.as_str() {
                    "GenerateBlockArray" | "GenerateBlock" | "StatementBlock" | "InstanceArray" => {
                        if !matches!(mn.get("isUninstantiated"), Some(Value::Bool(true))) {
                            stack.push(m);
                        }
                    }
                    "Instance" => {
                        if let Some(b) = body_of(ast, mn)
                            && is_interface(ast, b)
                            && seen.insert(b)
                        {
                            out.insert(m);
                        }
                    }
                    _ => {}
                }
            }
        }
    }
    out
}

/// For each node below an instance body, the innermost body that holds it. The `port` of a
/// connection is a member of the connected body and is not followed.
fn homes(ast: &Ast) -> Vec<Option<NodeId>> {
    let mut out = vec![None; ast.nodes().len()];
    for (i, n) in ast.nodes().iter().enumerate() {
        if n.kind != "InstanceBody" {
            continue;
        }
        let body = NodeId(u32::try_from(i).unwrap_or(u32::MAX));
        let mut stack = vec![n];
        while let Some(n) = stack.pop() {
            let mut values: Vec<&Value> = n.fields.iter().map(|(_, v)| v).collect();
            while let Some(v) = values.pop() {
                match v {
                    Value::Node(id) => {
                        let c = ast.inspect(*id);
                        if c.kind != "InstanceBody" && out[id.index()].is_none() {
                            out[id.index()] = Some(body);
                            stack.push(c);
                        }
                    }
                    Value::List(items) => values.extend(items),
                    Value::Obj(items) => {
                        values.extend(items.iter().filter(|(k, _)| k != "port").map(|(_, v)| v));
                    }
                    _ => {}
                }
            }
        }
    }
    out
}

/// Where the `symbol` link of a name goes.
enum Goal {
    /// Where slang points it.
    Keep,
    /// A node of the file.
    Node(NodeId),
    /// The member of a port element or of an instance that does not own its body: its key and the
    /// node to make for it if it is the first name that reaches it.
    Member((NodeId, Vec<u32>), String, Box<Node>),
    /// No signal of the module.
    Outside,
}

/// A node that stands for the member `name` of an interface, with the type of the name `n`.
fn member_node(n: &Node, name: &str) -> Node {
    Node {
        context: "SymbolKind",
        kind: "ModportPort".to_owned(),
        name: name.to_owned(),
        span: n.span,
        refused: false,
        addr: None,
        fields: n
            .get("type")
            .map(|t| ("type".to_owned(), t.clone()))
            .into_iter()
            .collect(),
    }
}

/// What the reader knows about the bodies.
struct Bodies {
    homes: Vec<Option<NodeId>>,
    owners: BTreeSet<NodeId>,
}

impl Bodies {
    fn home(&self, id: NodeId) -> Option<NodeId> {
        self.homes.get(id.index()).copied().flatten()
    }
}

/// Where the member `last` goes for a name in the body `home` that starts at an interface port.
fn port_goal(
    ast: &Ast,
    b: &Bodies,
    n: &Node,
    home: Option<NodeId>,
    before: &[Step<'_>],
    last: &Step<'_>,
) -> Goal {
    let Some((port, rest)) = before.split_first() else {
        return Goal::Outside;
    };
    let Some(base) = port.target.filter(|p| b.home(*p) == home) else {
        return Goal::Outside;
    };
    let dims = match ast.inspect(base).get("dims") {
        Some(Value::List(d)) => d.len(),
        _ => 0,
    };
    // One index for each dimension, then at most the modport, then the member. Anything
    // else goes into an interface inside the interface of the port.
    let (elems, modport) = rest.split_at(dims.min(rest.len()));
    let pos: Option<Vec<u32>> = elems
        .iter()
        .map(|s| {
            s.index
                .filter(|_| matches!(s.kind, "Instance" | "InstanceArray"))
        })
        .collect();
    match (pos, modport) {
        (
            Some(pos),
            []
            | [
                Step {
                    kind: "Modport", ..
                },
            ],
        ) if pos.len() == dims && matches!(last.kind, "ModportPort" | "Variable" | "Net") => {
            Goal::Member(
                (base, pos),
                last.name.to_owned(),
                Box::new(member_node(n, last.name)),
            )
        }
        _ => Goal::Outside,
    }
}

fn goal(ast: &Ast, b: &Bodies, id: NodeId) -> Result<Goal, Diagnostic> {
    let n = ast.inspect(id);
    let path = steps(n.get("path"), "ExpressionKind::HierarchicalValue")?;
    let written = match n.get("symbol") {
        Some(Value::Link(l)) => l.written(),
        _ => None,
    };
    let interface_of = |s: &Step<'_>| {
        s.target
            .filter(|_| s.kind == "Instance")
            .and_then(|i| body_of(ast, ast.inspect(i)))
            .filter(|body| is_interface(ast, *body))
    };
    let home = b.home(id);
    let through = path
        .iter()
        .any(|s| s.kind == "InterfacePort" || interface_of(s).is_some());
    // A name that ends in an interface body it is not part of goes through an interface too.
    let ends_in = written
        .and_then(|t| b.home(t))
        .is_some_and(|h| is_interface(ast, h) && home != Some(h));
    if !through && !ends_in {
        return Ok(Goal::Keep);
    }
    let Some((last, before)) = path.split_last() else {
        return Ok(Goal::Outside);
    };
    // The value of a parameter or an enum name is that of the symbol slang names.
    let is_constant = matches!(last.kind, "Parameter" | "EnumValue");
    if is_constant && written.is_some() {
        return Ok(Goal::Keep);
    }
    if home.is_none() || last.index.is_some() || path.iter().any(|s| s.slice) {
        return Ok(Goal::Outside);
    }
    if before.first().is_some_and(|s| s.kind == "InterfacePort") {
        return Ok(port_goal(ast, b, n, home, before, last));
    }
    // Interface instances: the first one is declared in the body of the name, each further one in
    // the body of the one before it, and the last one holds the member.
    let mut scope = home;
    let mut found = None;
    for (k, s) in before.iter().enumerate() {
        match s.kind {
            "GenerateBlockArray" | "GenerateBlock" | "StatementBlock" | "InstanceArray" => {}
            "Instance" => {
                let Some(body) = interface_of(s).filter(|_| {
                    s.target.and_then(|t| b.home(t)) == scope
                        // The nodes inside an interface are signals of the module only for the
                        // instance that owns the body.
                        && found.is_none_or(|(i, _, _)| b.owners.contains(&i))
                }) else {
                    return Ok(Goal::Outside);
                };
                scope = Some(body);
                found = s.target.map(|t| (t, body, k));
            }
            _ => return Ok(Goal::Outside),
        }
    }
    let Some((inst, body, at)) = found else {
        return Ok(Goal::Outside);
    };
    let owns = b.owners.contains(&inst);
    if at + 1 != before.len() {
        // A generate block of the interface: its nodes are signals for the owner only.
        return Ok(if owns && written.and_then(|t| b.home(t)) == Some(body) {
            Goal::Keep
        } else {
            Goal::Outside
        });
    }
    let Some(real) = members(ast.inspect(body)).find(|m| {
        let m = ast.inspect(*m);
        m.name == last.name && m.kind == last.kind
    }) else {
        return Ok(Goal::Outside);
    };
    Ok(match last.kind {
        "Variable" | "Net" if !owns => {
            let mut copy = ast.inspect(real).clone();
            copy.addr = None;
            Goal::Member((inst, Vec::new()), last.name.to_owned(), Box::new(copy))
        }
        "Variable" | "Net" => Goal::Node(real),
        _ if is_constant => Goal::Node(real),
        _ => Goal::Outside,
    })
}

/// Points the names through interfaces of `ast` at the symbol of the port element or instance
/// they name (see the module documentation).
///
/// # Errors
///
/// `EQV0104` for a hierarchical name without its path.
pub(crate) fn resolve(ast: &mut Ast) -> Result<(), Diagnostic> {
    let homes = homes(ast);
    let mut nested = BTreeSet::new();
    for (i, n) in ast.nodes().iter().enumerate() {
        let id = NodeId(u32::try_from(i).unwrap_or(u32::MAX));
        let home = homes.get(i).copied().flatten();
        if n.kind == "Instance" && home.is_some_and(|h| is_interface(ast, h)) {
            nested.insert(id);
        }
    }
    let b = Bodies {
        owners: owners(ast, &nested),
        homes,
    };
    let mut members: BTreeMap<(NodeId, Vec<u32>), BTreeMap<String, NodeId>> = BTreeMap::new();
    for i in 0..ast.nodes().len() {
        let id = NodeId(u32::try_from(i).unwrap_or(u32::MAX));
        if ast.inspect(id).kind != "HierarchicalValue" {
            continue;
        }
        let next = u32::try_from(ast.nodes.len())
            .map(NodeId)
            .map_err(|_| Diagnostic::new(EQV0104, "too many nodes"))?;
        let target = match goal(ast, &b, id)? {
            Goal::Keep => continue,
            Goal::Node(id) => id,
            Goal::Outside => {
                let n = ast.inspect(id);
                let name = match n.get("symbol") {
                    Some(Value::Link(l)) => l.name.clone(),
                    _ => String::new(),
                };
                let node = member_node(n, &name);
                ast.nodes.push(node);
                next
            }
            Goal::Member(key, name, node) => {
                let of = members.entry(key).or_default();
                if let Some(&id) = of.get(&name) {
                    id
                } else {
                    ast.nodes.push(*node);
                    of.insert(name, next);
                    next
                }
            }
        };
        for (k, v) in &mut ast.nodes[i].fields {
            if k == "symbol"
                && let Value::Link(l) = v
            {
                l.set_target(Some(target));
            }
        }
    }
    ast.ifaces = Ifaces {
        members,
        owners: b.owners,
        nested,
    };
    Ok(())
}
