//! Interfaces, modports and interface ports (IEEE 1800-2023 25), and arrays of them.
//!
//! An interface instance is read as part of the module that instantiates it: its nets and
//! variables are signals of that module, named by the instance (`bus.data`, `x[1].data` for an
//! element of an array), and its input ports are driven by the connections of the instance
//! (`hier.rs`, `declare_iface_instance`). A module with an interface port that names a modport has
//! one port of its own for each member of the modport, named `<port>.<member>` (`<port>[<i>].<member>`
//! for the element with the declared index `i` of an array port), an input for an input member and
//! an output for an output member (`declare_iface_port`); the instance connects each of them to
//! the signal of the interface (`iface_connections`), also when the interface reaches the instance
//! through an interface port of the module that instantiates it. A reference to a member inside
//! the module (`HierarchicalValue`) reads and drives the signal of that port; `crate::iface_refs`
//! finds it from the path of the name.
//!
//! An array of interface instances connected to an array port (`connected`, 23.3.3.5): the
//! elements are matched by position from the left, whatever the indices and the direction of the
//! two ranges. The connection names a whole array, a slice or an element. If the connected instance
//! is itself an element of an array of module instances and the connection has the dimensions of
//! that array in front of those of the port, each instance takes the part at its own position from
//! the left.
//!
//! Refused: an interface port without a modport or without a connection (`EQV0160`), a modport
//! member that is not an input or output port (`EQV0161`) or that names an expression (`EQV0165`),
//! an interface with a port that is not an input (`EQV0162`), an array connection of another form
//! (`EQV0131`).
//!
//! Cost of a connection: `O(elements)`.

use craft_api::coverage::Construct;
use craft_api::diag::Diagnostic;

use crate::ast::{Ast, Node, NodeId, Value};
use crate::codes::{EQV0104, EQV0131, EQV0135};
use crate::map::expr::{ExprCtx, parse_range};
use crate::map::hier::{BodyMap, not_mapped};

/// The slang kinds this module maps, as `Supported` rows (context: the enum, name: the value).
pub const SUPPORTED: &[Construct] = craft_api::construct_table! {
    Supported("SymbolKind", "an interface port or an array of them: the ports `<port>.<member>` of the module, one for each member of the modport named by the connection, 25.5"; "InterfacePort");
    Supported("SymbolKind", "a modport of an interface instance: its input and output ports give the ports of a module that uses it, 25.5"; "Modport");
    Supported("SymbolKind", "a member of a modport: an input or an output port that names a variable or net of the interface, 25.5"; "ModportPort");
};

type R<T> = Result<T, Vec<Diagnostic>>;

/// Maps a construct of an interface that has no rule yet into `bm`: always `EQV0101`.
///
/// # Errors
///
/// `EQV0101`.
pub fn map_member(_bm: &mut BodyMap<'_>, member: &Node) -> Result<(), Vec<Diagnostic>> {
    Err(not_mapped(member, "an interface construct"))
}

/// An interface of the module that holds a connection.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Slot {
    /// An interface instance, by its node.
    Instance(NodeId),
    /// An element of an interface port: the port and the position in each dimension, 0 for the
    /// lowest index.
    Port(NodeId, Vec<u32>),
}

/// One dimension of an array: the declared bounds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Dim {
    left: i64,
    right: i64,
}

impl Dim {
    pub(crate) fn new((left, right): (i64, i64)) -> Dim {
        Dim { left, right }
    }

    /// The number of elements.
    pub(crate) fn len(self) -> usize {
        usize::try_from(self.left.abs_diff(self.right))
            .unwrap_or(usize::MAX)
            .saturating_add(1)
    }

    /// The declared index of the element at the place `k` from the left.
    pub(crate) fn index(self, k: usize) -> i64 {
        let k = i64::try_from(k).unwrap_or(i64::MAX);
        if self.left <= self.right {
            self.left.saturating_add(k)
        } else {
            self.left.saturating_sub(k)
        }
    }

    /// The place from the left of the element at the position `pos` from the lowest index, and
    /// the other way round.
    pub(crate) fn flip(self, pos: usize) -> usize {
        if self.left <= self.right {
            pos
        } else {
            (self.len() - 1).saturating_sub(pos)
        }
    }
}

/// The interfaces a connection names: an array of any number of dimensions, the last dimension
/// running fastest, each from the left.
#[derive(Clone, Debug)]
struct Named {
    dims: Vec<usize>,
    slots: Vec<Slot>,
}

impl Named {
    /// The part at the place `k` of the first dimension.
    fn at(mut self, k: usize) -> Named {
        let n = self.dims.remove(0);
        let each = self.slots.len() / n.max(1);
        self.slots = self.slots.into_iter().skip(k * each).take(each).collect();
        self
    }
}

fn malformed(n: &Node, key: &str) -> Vec<Diagnostic> {
    vec![
        Diagnostic::new(
            EQV0104,
            format!(
                "node `{}::{}` `{}` lacks the member `{key}` in the form the serializer writes",
                n.context, n.kind, n.name
            ),
        )
        .with_payload(crate::ast::at_payload(n)),
    ]
}

fn refuse(n: &Node, why: &str) -> Vec<Diagnostic> {
    vec![
        Diagnostic::new(
            EQV0131,
            format!("the connection of the interface port `{}` {why}", n.name),
        )
        .with_payload(crate::ast::at_payload(n)),
    ]
}

/// The most elements an array of interface ports may have.
const MAX_ELEMENTS: usize = 1 << 16;

/// The declared dimensions of an interface port, outermost first; none for a port that is no
/// array.
///
/// # Errors
///
/// `EQV0135` for more than [`MAX_ELEMENTS`] elements, `EQV0104` for a damaged file.
pub(crate) fn port_dims(port: &Node) -> R<Vec<Dim>> {
    let dims = declared_dims(port)?;
    let count = dims
        .iter()
        .try_fold(1usize, |n, d| n.checked_mul(d.len()))
        .filter(|n| *n <= MAX_ELEMENTS);
    if count.is_none() {
        return Err(vec![
            Diagnostic::new(
                EQV0135,
                format!(
                    "the interface port `{}` has more than {MAX_ELEMENTS} elements",
                    port.name
                ),
            )
            .with_payload(crate::ast::at_payload(port)),
        ]);
    }
    Ok(dims)
}

fn declared_dims(port: &Node) -> R<Vec<Dim>> {
    match port.get("dims") {
        None => Ok(Vec::new()),
        Some(Value::List(items)) => items
            .iter()
            .map(|v| match v {
                Value::Str(s) => parse_range(s)
                    .map(Dim::new)
                    .ok_or_else(|| malformed(port, "dims")),
                _ => Err(malformed(port, "dims")),
            })
            .collect(),
        Some(_) => Err(malformed(port, "dims")),
    }
}

/// The elements of an array of the dimensions `dims`, the last dimension running fastest: the
/// places from the left.
pub(crate) fn places(dims: &[usize]) -> Vec<Vec<usize>> {
    let mut out = vec![Vec::new()];
    for &n in dims {
        out = out
            .into_iter()
            .flat_map(|p| {
                (0..n).map(move |k| {
                    let mut q = p.clone();
                    q.push(k);
                    q
                })
            })
            .collect();
    }
    out
}

/// The first interface instance under the member `iface` of a connection.
pub(crate) fn first_instance(ast: &Ast, port: &Node, v: &Value) -> R<NodeId> {
    let mut v = v;
    loop {
        let Value::Obj(m) = v else {
            return Err(malformed(port, "iface"));
        };
        match m.first() {
            Some((k, Value::Link(l))) if k == "instance" => {
                return ast.target(l).map_err(|d| vec![d]);
            }
            Some((k, _)) if k == "range" => match m.iter().find(|(k, _)| k == "elements") {
                Some((_, Value::List(items))) if !items.is_empty() => v = &items[0],
                _ => return Err(malformed(port, "iface")),
            },
            _ => return Err(malformed(port, "iface")),
        }
    }
}

/// The interface instances under the member `iface` of a connection. slang lists the elements of
/// an array by increasing index.
fn instances(ast: &Ast, port: &Node, v: &Value) -> R<Named> {
    let Value::Obj(m) = v else {
        return Err(malformed(port, "iface"));
    };
    let get = |k: &str| m.iter().find(|(n, _)| n == k).map(|(_, v)| v);
    if let Some(Value::Link(l)) = get("instance") {
        let id = ast.target(l).map_err(|d| vec![d])?;
        return Ok(Named {
            dims: Vec::new(),
            slots: vec![Slot::Instance(id)],
        });
    }
    let (Some(Value::Str(range)), Some(Value::List(items))) = (get("range"), get("elements"))
    else {
        return Err(malformed(port, "iface"));
    };
    let dim = Dim::new(parse_range(range).ok_or_else(|| malformed(port, "iface"))?);
    if items.is_empty() || items.len() != dim.len() {
        return Err(malformed(port, "iface"));
    }
    let mut dims = Vec::new();
    let mut slots = Vec::new();
    for k in 0..items.len() {
        let row = instances(ast, port, &items[dim.flip(k)])?;
        if k > 0 && row.dims != dims {
            return Err(malformed(port, "iface"));
        }
        dims = row.dims;
        slots.extend(row.slots);
    }
    dims.insert(0, items.len());
    Ok(Named { dims, slots })
}

/// The interface instances on the path of a connection that starts at no interface port, in order.
/// The path is empty for the plain name of an instance.
pub(crate) fn path_instances(ast: &Ast, port: &Node, fields: &[(String, Value)]) -> R<Vec<NodeId>> {
    let Some((_, Value::List(steps))) = fields.iter().find(|(k, _)| k == "ifacePath") else {
        return Err(malformed(port, "ifacePath"));
    };
    let mut out = Vec::new();
    for step in steps {
        let Value::Obj(m) = step else {
            return Err(malformed(port, "ifacePath"));
        };
        let get = |k: &str| m.iter().find(|(n, _)| n == k).map(|(_, v)| v);
        match (get("symbolKind"), get("symbol")) {
            (Some(Value::Str(k)), Some(Value::Link(l))) if k == "Instance" => {
                out.push(ast.target(l).map_err(|d| vec![d])?);
            }
            (Some(Value::Str(_)), Some(Value::Link(_))) => {}
            _ => return Err(malformed(port, "ifacePath")),
        }
    }
    Ok(out)
}

/// The elements of an interface port of the module itself that the path of a connection names,
/// or `None` if the path starts at no interface port.
fn forwarded(ast: &Ast, port: &Node, path: &Value) -> R<Option<Named>> {
    let Value::List(items) = path else {
        return Err(malformed(port, "ifacePath"));
    };
    let field = |i: &'_ Value, k: &str| match i {
        Value::Obj(m) => m.iter().find(|(n, _)| n == k).map(|(_, v)| v.clone()),
        _ => None,
    };
    let Some((first, rest)) = items.split_first() else {
        return Ok(None);
    };
    if !matches!(field(first, "symbolKind"), Some(Value::Str(k)) if k == "InterfacePort") {
        return Ok(None);
    }
    let Some(Value::Link(l)) = field(first, "symbol") else {
        return Err(malformed(port, "ifacePath"));
    };
    let own = ast.target(&l).map_err(|d| vec![d])?;
    let dims = port_dims(ast.node(own).map_err(|d| vec![d])?)?;
    let mut named = Named {
        dims: dims.iter().map(|d| d.len()).collect(),
        slots: places(&dims.iter().map(|d| d.len()).collect::<Vec<_>>())
            .into_iter()
            .map(|p| {
                let pos = p
                    .iter()
                    .zip(&dims)
                    .map(|(k, d)| u32::try_from(d.flip(*k)).unwrap_or(u32::MAX))
                    .collect();
                Slot::Port(own, pos)
            })
            .collect(),
    };
    let number = |v: Option<Value>| match v {
        Some(Value::Num(n)) => n.parse::<usize>().ok(),
        _ => None,
    };
    // The dimension that the next index selects, and how it runs.
    let mut at = 0;
    for step in rest {
        let Some(Value::Str(kind)) = field(step, "symbolKind") else {
            return Err(malformed(port, "ifacePath"));
        };
        let first = number(field(step, "first")).zip(number(field(step, "last")));
        match (kind.as_str(), number(field(step, "index")), first) {
            ("Instance" | "InstanceArray", Some(pos), None) => {
                let (Some(dim), Some(&n)) = (dims.get(at), named.dims.first()) else {
                    return Err(refuse(port, "has more indices than the array"));
                };
                if pos >= n {
                    return Err(malformed(port, "ifacePath"));
                }
                named = named.at(if dim.left <= dim.right {
                    pos
                } else {
                    n - 1 - pos
                });
                at += 1;
            }
            // A slice is the last select; its elements keep their direction.
            ("InstanceArray", None, Some((lo, hi))) => {
                let (Some(dim), Some(&n)) = (dims.get(at), named.dims.first()) else {
                    return Err(refuse(port, "has more indices than the array"));
                };
                if lo > hi || hi >= n {
                    return Err(malformed(port, "ifacePath"));
                }
                let from = if dim.left <= dim.right {
                    lo
                } else {
                    n - 1 - hi
                };
                let each = named.slots.len() / n;
                named.slots = named
                    .slots
                    .into_iter()
                    .skip(from * each)
                    .take((hi - lo + 1) * each)
                    .collect();
                named.dims[0] = hi - lo + 1;
            }
            ("Modport" | "InterfacePort", None, None) => {}
            _ => {
                return Err(refuse(
                    port,
                    "goes through a scope the mapping does not read",
                ));
            }
        }
    }
    Ok(Some(named))
}

/// The interfaces that the connection `fields` gives the elements of the interface port `port`,
/// in the order of the elements from the left (one for a port that is no array). `place` holds,
/// for an instance that is an element of an array of instances, its place from the left in each
/// dimension and the number of places there.
///
/// # Errors
///
/// `EQV0131` for a connection whose dimensions do not fit the port, `EQV0104` for a damaged file.
pub(crate) fn connected(
    ctx: &ExprCtx<'_>,
    port: &Node,
    fields: &[(String, Value)],
    place: &[(usize, usize)],
) -> R<Vec<Slot>> {
    let ast = ctx.ast;
    let field = |k: &str| fields.iter().find(|(n, _)| n == k).map(|(_, v)| v);
    let path = field("ifacePath").ok_or_else(|| malformed(port, "ifacePath"))?;
    let named = match forwarded(ast, port, path)? {
        Some(n) => n,
        None => instances(
            ast,
            port,
            field("iface").ok_or_else(|| malformed(port, "iface"))?,
        )?,
    };
    let want: Vec<usize> = port_dims(port)?.iter().map(|d| d.len()).collect();
    if named.dims == want {
        return Ok(in_order(ctx, named.slots));
    }
    let outer: Vec<usize> = place.iter().map(|p| p.1).collect();
    if named.dims.len() == outer.len() + want.len()
        && named.dims.starts_with(&outer)
        && named.dims.ends_with(&want)
    {
        let mut own = named;
        for (k, n) in place {
            own = own.at(if from_right(ctx) { n - 1 - k } else { *k });
        }
        return Ok(in_order(ctx, own.slots));
    }
    Err(refuse(
        port,
        &format!(
            "has the dimensions {:?}, the port has {want:?}{}",
            named.dims,
            if outer.is_empty() {
                String::new()
            } else {
                format!(" in an array of instances of {outer:?}")
            }
        ),
    ))
}

/// The seeded fault matches the elements from the right.
fn in_order(ctx: &ExprCtx<'_>, mut slots: Vec<Slot>) -> Vec<Slot> {
    if from_right(ctx) {
        slots.reverse();
    }
    slots
}

#[cfg(feature = "mutation-controls")]
fn from_right(ctx: &ExprCtx<'_>) -> bool {
    ctx.rules.mutation() == Some(craft_model::rules::Mutation::IfaceArrayFromRight)
}

#[cfg(not(feature = "mutation-controls"))]
fn from_right(_ctx: &ExprCtx<'_>) -> bool {
    false
}
