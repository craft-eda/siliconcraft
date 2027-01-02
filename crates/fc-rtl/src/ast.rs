//! The typed view of the slang AST JSON.
//!
//! The reader (`json.rs`) turns the text slang's serializer wrote into an arena of [`Node`]s.
//! A node is a JSON object with a `kind`; the arena holds every node once, in the order of its
//! first appearance (a preorder of the file), so a [`NodeId`] is the same in every run. The
//! other members of a node are its [`Value`] fields in file order. A link (`"<address> <name>"`)
//! is a [`Value::Link`] that points at the node it names. The slang addresses stay private to
//! the reader: they are never ordered, compared by value outside the reader, or printed.
//!
//! [`Ast::canonical_dump`] is the deterministic text of the arena for the fixture checks.

use std::fmt::Write as _;

use craft_api::diag::Diagnostic;

use crate::codes::{EQV0101, EQV0105};

/// The index of a node in the arena of an [`Ast`], in creation order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct NodeId(pub u32);

impl NodeId {
    /// The index as `usize`.
    #[must_use]
    pub fn index(self) -> usize {
        self.0 as usize
    }
}

/// A source position: the file (an index into [`Ast::files`]), the line and column where the
/// node starts and, for a node that slang gives a range (expressions, statements), where it ends.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Span {
    /// The index into [`Ast::files`].
    pub file: u32,
    /// The first line (1-based).
    pub line: u32,
    /// The first column (1-based).
    pub column: u32,
    /// The last line; the first line if slang gives no range.
    pub end_line: u32,
    /// The last column; the first column if slang gives no range.
    pub end_column: u32,
}

impl Span {
    /// The position as the payload of a diagnostic; [`locate`] turns it into `file:line:column`
    /// where the file list is at hand.
    #[must_use]
    pub(crate) fn payload(self) -> serde_json::Value {
        serde_json::json!({"span": {"file": self.file, "line": self.line, "column": self.column}})
    }
}

/// The payload of a diagnostic at `n`: its source position, or null if slang wrote none.
#[must_use]
pub(crate) fn at_payload(n: &Node) -> serde_json::Value {
    n.span.map_or(serde_json::Value::Null, Span::payload)
}

/// Gives each diagnostic without a position the position of `n`, the closest node with one
/// that the error passed through (a type node has none, so a refusal of a type names the
/// symbol, expression or statement that reads it). Cost: one look at each diagnostic, on the
/// error path only.
#[must_use]
pub(crate) fn place_unplaced(n: &Node, mut diags: Vec<Diagnostic>) -> Vec<Diagnostic> {
    let Some(s) = n.span else {
        return diags;
    };
    for d in &mut diags {
        if d.payload.get("span").is_some() {
            continue;
        }
        match &mut d.payload {
            serde_json::Value::Null => d.payload = s.payload(),
            serde_json::Value::Object(map) => {
                if let serde_json::Value::Object(p) = s.payload()
                    && let Some(v) = p.get("span")
                {
                    map.insert("span".to_owned(), v.clone());
                }
            }
            _ => {}
        }
    }
    diags
}

/// `file:line:column` of `n`, or an empty string if slang wrote no position.
#[must_use]
pub(crate) fn place(files: &[String], n: &Node) -> String {
    n.span.map_or_else(String::new, |s| place_of(files, s))
}

fn place_of(files: &[String], s: Span) -> String {
    let file = files.get(s.file as usize).map_or("?", String::as_str);
    format!("{file}:{}:{}", s.line, s.column)
}

/// Appends ` at file:line:column` to each diagnostic whose payload holds a position
/// ([`at_payload`]), so a refusal names the source it comes from.
#[must_use]
pub(crate) fn locate(files: &[String], diags: Vec<Diagnostic>) -> Vec<Diagnostic> {
    diags
        .into_iter()
        .map(|mut d| {
            d.message = format!("{}{}", d.message, place_suffix(files, &d));
            d
        })
        .collect()
}

/// ` at file:line:column` for a diagnostic whose payload holds a position ([`at_payload`]),
/// else the empty string.
#[must_use]
pub(crate) fn place_suffix(files: &[String], d: &Diagnostic) -> String {
    let s = d.payload.get("span").and_then(|s| {
        let f = |k: &str| s.get(k).and_then(serde_json::Value::as_u64);
        Some(Span {
            file: u32::try_from(f("file")?).ok()?,
            line: u32::try_from(f("line")?).ok()?,
            column: u32::try_from(f("column")?).ok()?,
            end_line: 0,
            end_column: 0,
        })
    });
    s.map_or_else(String::new, |s| format!(" at {}", place_of(files, s)))
}

/// A link to another symbol of the file. The only way to follow it is [`Ast::target`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Link {
    /// The address slang printed. Opaque: used by the reader to find the target only.
    pub(crate) addr: u64,
    /// True if slang writes the target into the file for a node the walk from the root reaches
    /// (`internalSymbol`, `definition`, `body`), so a missing target is `EQV0105` at read time.
    pub(crate) strict: bool,
    /// The name slang printed after the address: for messages, and the name of the loop variable
    /// of a generate loop (`loopVariable`), whose symbol the file does not always hold.
    pub name: String,
    /// The node the link names, `None` if the file does not hold it (a built-in net type, the
    /// variable of a generate loop, a symbol inside `connections`).
    target: Option<NodeId>,
}

impl Link {
    pub(crate) fn new(addr: u64, strict: bool, name: String) -> Self {
        Link {
            addr,
            strict,
            name,
            target: None,
        }
    }

    pub(crate) fn set_target(&mut self, target: Option<NodeId>) {
        self.target = target;
    }

    /// The node the link names, if the file holds it.
    pub(crate) fn written(&self) -> Option<NodeId> {
        self.target
    }

    pub(crate) fn is_unresolved(&self) -> bool {
        self.target.is_none()
    }
}

/// The value of a member of a node.
#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    /// JSON `null`.
    Null,
    /// A boolean.
    Bool(bool),
    /// A number, as the text slang wrote it.
    Num(String),
    /// A string.
    Str(String),
    /// A constant in the form slang prints (`4'b10x1`, `-3`, `2.5`), checked by the reader.
    Const(String),
    /// A link to a symbol.
    Link(Link),
    /// A node of the arena.
    Node(NodeId),
    /// An array.
    List(Vec<Value>),
    /// An object without a `kind` (a port connection, a named argument): members in file order.
    Obj(Vec<(String, Value)>),
}

/// One node of the AST.
#[derive(Clone, Debug, PartialEq)]
pub struct Node {
    /// The slang enum of `kind`: `SymbolKind` for a node with an address, else the first of
    /// `StatementKind`, `ExpressionKind`, `TimingControlKind` and the other node enums that has
    /// the value.
    pub context: &'static str,
    /// The slang enum value.
    pub kind: String,
    /// The `name` member; empty if the node has none.
    pub name: String,
    /// The position, if slang wrote one.
    pub span: Option<Span>,
    /// True if the mapping does not support the kind (`EQV0101`).
    pub refused: bool,
    /// The address of a symbol; opaque.
    pub(crate) addr: Option<u64>,
    /// The other members, in file order.
    pub fields: Vec<(String, Value)>,
}

impl Node {
    /// The member `key`, if the node has it.
    #[must_use]
    pub fn get(&self, key: &str) -> Option<&Value> {
        self.fields.iter().find(|(k, _)| k == key).map(|(_, v)| v)
    }
}

/// The AST of one slang run.
#[derive(Clone, Debug, PartialEq)]
pub struct Ast {
    /// The root symbol (`$root`).
    pub root: NodeId,
    /// The nodes of the `definitions` array, in file order.
    pub definitions: Vec<NodeId>,
    /// The source files, in order of first use.
    pub files: Vec<String>,
    pub(crate) nodes: Vec<Node>,
    /// What the names through interfaces reach.
    pub(crate) ifaces: crate::iface_refs::Ifaces,
}

/// A top-level instance with its body: the structural view of the supported kinds.
#[derive(Clone, Copy, Debug)]
pub struct InstanceView<'a> {
    /// The `Instance` node.
    pub instance: &'a Node,
    /// The `InstanceBody` node, if the instance has one in the file.
    pub body: Option<&'a Node>,
}

impl Ast {
    /// The node with this id, for a mapping rule: a node of a kind the mapping refuses is
    /// `EQV0101`, so a rule cannot read a refused construct by accident. This is the only
    /// accessor a mapping uses to read a child.
    ///
    /// # Errors
    ///
    /// `EQV0101` if the node is of a refused kind.
    ///
    /// # Panics
    ///
    /// If the id is not one of this arena.
    pub fn node(&self, id: NodeId) -> Result<&Node, Diagnostic> {
        let n = self.inspect(id);
        if n.refused {
            return Err(Diagnostic::new(
                EQV0101,
                format!(
                    "slang construct `{}::{}` is not supported by the equivalence RTL mapping",
                    n.context, n.kind
                ),
            ));
        }
        Ok(n)
    }

    /// The node with this id whatever its kind, for tests and dumps. A mapping rule uses
    /// [`Ast::node`].
    ///
    /// # Panics
    ///
    /// If the id is not one of this arena.
    #[must_use]
    #[allow(clippy::indexing_slicing, reason = "ids come from this arena")]
    pub fn inspect(&self, id: NodeId) -> &Node {
        &self.nodes[id.index()]
    }

    /// The node a link names.
    ///
    /// # Errors
    ///
    /// `EQV0105` if the file does not hold the symbol.
    pub fn target(&self, link: &Link) -> Result<NodeId, Diagnostic> {
        link.target.ok_or_else(|| {
            Diagnostic::new(
                EQV0105,
                format!("the link to `{}` names no symbol of the file", link.name),
            )
        })
    }

    /// The child node under `key` of `parent`: `None` if the member is absent or is not a node.
    ///
    /// # Errors
    ///
    /// `EQV0101` if the child is of a refused kind.
    pub fn child(&self, parent: &Node, key: &str) -> Result<Option<&Node>, Diagnostic> {
        match parent.get(key) {
            Some(Value::Node(id)) => self.node(*id).map(Some),
            _ => Ok(None),
        }
    }

    /// Every node in creation order.
    #[must_use]
    pub fn nodes(&self) -> &[Node] {
        &self.nodes
    }

    /// The members of the root: the compilation units and the top instances.
    #[must_use]
    pub fn root_members(&self) -> Vec<NodeId> {
        match self.inspect(self.root).get("members") {
            Some(Value::List(items)) => items
                .iter()
                .filter_map(|v| match v {
                    Value::Node(id) => Some(*id),
                    _ => None,
                })
                .collect(),
            _ => Vec::new(),
        }
    }

    /// The top instances of the design, each with its body.
    #[must_use]
    pub fn top_instances(&self) -> Vec<InstanceView<'_>> {
        self.root_members()
            .into_iter()
            .map(|id| self.inspect(id))
            .filter(|n| n.context == "SymbolKind" && n.kind == "Instance")
            .map(|instance| InstanceView {
                instance,
                body: match instance.get("body") {
                    Some(Value::Node(b)) => Some(self.inspect(*b)),
                    _ => None,
                },
            })
            .collect()
    }

    /// The links that name a symbol the file does not write, in file order, as the printed names.
    #[must_use]
    pub fn unwritten_links(&self) -> Vec<&str> {
        let mut out = Vec::new();
        for n in &self.nodes {
            for (_, v) in &n.fields {
                collect_unwritten(v, &mut out);
            }
        }
        out
    }

    /// The deterministic text of the AST: the arena in creation order, one line per node and per
    /// member, links as `-> #<node index> <name>`, no address. Two runs of the worker on one
    /// bundle give the same text.
    #[must_use]
    pub fn canonical_dump(&self) -> String {
        let mut out = String::new();
        let _ = writeln!(out, "root #{}", self.root.0);
        for d in &self.definitions {
            let _ = writeln!(out, "definition #{}", d.0);
        }
        for (i, f) in self.files.iter().enumerate() {
            let _ = writeln!(out, "file {i} {f}");
        }
        for (i, n) in self.nodes.iter().enumerate() {
            let _ = write!(out, "#{i} {}::{} {:?}", n.context, n.kind, n.name);
            if n.refused {
                out.push_str(" refused");
            }
            if let Some(s) = n.span {
                let _ = write!(
                    out,
                    " @{}:{}:{}-{}:{}",
                    s.file, s.line, s.column, s.end_line, s.end_column
                );
            }
            out.push('\n');
            for (k, v) in &n.fields {
                out.push_str("  ");
                out.push_str(k);
                out.push_str(" = ");
                dump_value(v, &mut out);
                out.push('\n');
            }
        }
        out
    }
}

fn collect_unwritten<'a>(v: &'a Value, out: &mut Vec<&'a str>) {
    match v {
        Value::Link(l) if l.is_unresolved() => out.push(&l.name),
        Value::List(items) => items.iter().for_each(|i| collect_unwritten(i, out)),
        Value::Obj(items) => items.iter().for_each(|(_, i)| collect_unwritten(i, out)),
        _ => {}
    }
}

fn dump_value(v: &Value, out: &mut String) {
    match v {
        Value::Null => out.push_str("null"),
        Value::Bool(b) => {
            let _ = write!(out, "{b}");
        }
        Value::Num(n) => out.push_str(n),
        Value::Str(s) => {
            let _ = write!(out, "{s:?}");
        }
        Value::Const(c) => {
            let _ = write!(out, "const {c}");
        }
        Value::Link(l) => match l.target {
            Some(t) => {
                let _ = write!(out, "-> #{} {}", t.0, l.name);
            }
            None => {
                let _ = write!(out, "-> (not written) {}", l.name);
            }
        },
        Value::Node(n) => {
            let _ = write!(out, "#{}", n.0);
        }
        Value::List(items) => {
            out.push('[');
            for (i, it) in items.iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                dump_value(it, out);
            }
            out.push(']');
        }
        Value::Obj(items) => {
            out.push('{');
            for (i, (k, it)) in items.iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                out.push_str(k);
                out.push_str(": ");
                dump_value(it, out);
            }
            out.push('}');
        }
    }
}
