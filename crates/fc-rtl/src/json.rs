//! The reader of the slang AST JSON text.
//!
//! The text is what the `--ast-json` mode of the slang worker writes: slang's own serializer
//! output with source information and detailed types, object addresses renumbered. The reader
//! never sees the exchange of the synthesis frontend.
//!
//! Cost, for a file of `n` bytes:
//!
//! 1. A linear pre-scan of the raw bytes counts `[` and `{` nesting outside strings and refuses
//!    a depth above [`MAX_DEPTH`] (`EQV0106`) before the parser sees the input. The parser then
//!    runs without its own recursion limit (`serde_json` feature `unbounded_depth`) on a thread
//!    (the input is copied once for it) whose stack holds [`MAX_DEPTH`] levels, so no input overflows the stack. `serde_stacker`
//!    was not needed: the cap is a refusal with a code, and the thread is one allocation of
//!    address space that the system commits only as far as the file nests.
//! 2. `serde_json` builds a value tree (`O(n)` time, a small multiple of `n` bytes of memory
//!    while it lives), which is converted once into the node arena of [`Ast`] and dropped. The
//!    peak is the file bytes, the value tree and the arena together.
//! 3. Links are resolved in a second pass over the arena through a hash map from address to
//!    node (`O(nodes + links)`; the map is only looked up, never iterated).
//!
//! No step is quadratic. A count read from the file never sizes an allocation: vectors grow as
//! elements are read.

use std::collections::{BTreeMap, HashMap};

use craft_api::coverage::{Construct, Support};
use craft_api::diag::Diagnostic;
use serde::Deserialize;
use serde::de::{self, MapAccess, SeqAccess, Visitor};

use crate::ast::{Ast, Link, Node, NodeId, Span, Value};

/// The deepest nesting of lists and plain objects inside one node. A node is an arena entry, so
/// only these nest in a [`Value`]; the cap keeps dump, clone, compare and drop of a value inside
/// the stack of any thread.
pub const MAX_VALUE_DEPTH: usize = 64;
use crate::codes::{EQV0102, EQV0104, EQV0105, EQV0106, EQV0107, EQV0108, EQV0109, EQV0110};

/// The structural kinds the reader needs, as `Supported` rows (context: the enum, name: the
/// value). The other kinds are read into the arena too and marked `refused`.
pub const SUPPORTED: &[Construct] = craft_api::construct_table! {
    Supported("SymbolKind", "the root of the design"; "Root");
    Supported("SymbolKind", "a compilation unit, no members are mapped from it"; "CompilationUnit");
    Supported("SymbolKind", "a top or child instance; a name with `/` is refused with EQV0353"; "Instance");
    Supported("SymbolKind", "the body of an instance"; "InstanceBody");
    Supported("SymbolKind", "a module definition of the `definitions` array"; "Definition");
};

/// The deepest nesting of `[` and `{` the reader accepts.
pub const MAX_DEPTH: usize = 8192;

/// The stack of the parser thread: [`MAX_DEPTH`] levels at well above the frame size of the
/// parser and of the conversion. The system commits the pages that are used only.
const STACK_BYTES: usize = 256 << 20;

/// The most diagnostics of one kind a failed read lists.
const MAX_LISTED: usize = 16;

/// The enums a node without an address can have its `kind` in, in the order they are tried. A
/// node with an address is a symbol (`SymbolKind`). A value that more than one enum has
/// (`Conditional`, `Case`) is read as the first enum here; a mapping rule only walks the
/// children of a parent it supports, so the context of a refused parent never matters.
const NODE_ENUMS: &[&str] = &[
    "StatementKind",
    "ExpressionKind",
    "TimingControlKind",
    "PatternKind",
    "ConstraintKind",
    "AssertionExprKind",
    "BinsSelectExprKind",
    "ProdKind",
    "SymbolKind",
];

/// The members that hold `"<address> <name>"`: those the worker renumbers (`slang-settings.md`).
const LINK_MEMBERS: &[&str] = &[
    "symbol",
    "member",
    "package",
    "internalSymbol",
    "target",
    "subroutine",
    "primitiveType",
    "pathSource",
    "pathDest",
    "modport",
    "loopVariable",
    "instance",
    "import",
    "ifaceInstance",
    "genericClass",
    "formal",
    "firstProduction",
    "field",
    "definition",
    "defaultNetType",
    "coverpoint",
    "checker",
    "body",
    "block",
    "baseGroup",
    "type",
    "baseType",
    "elementType",
    "indexType",
    "returnType",
    "targetType",
    "netType",
];

/// The link members whose target slang writes into the file when the node is a member of an
/// instance body: the internal symbol of a port, the definition of a body, the body of an
/// instance. The others can name a symbol that slang does not write: a built-in net type
/// (`defaultNetType`), the variable of a generate loop (`symbol` in the loop expressions), the
/// interface instance or modport of a port, a type or a primitive. Inside `connections` no link
/// is strict: slang writes the body of identical instances once, and the port of a second
/// instance links into the body it does not write.
const STRICT_LINKS: &[&str] = &["internalSymbol", "definition", "body"];

/// The members that hold a constant in slang's printed form.
const CONSTANT_MEMBERS: &[&str] = &["value", "constant"];

/// The position of the first byte at which the nesting of `[` and `{` outside strings is deeper
/// than `cap`. One pass over the bytes, no allocation.
#[must_use]
pub fn nesting_exceeds(json: &[u8], cap: usize) -> Option<usize> {
    let mut depth = 0usize;
    let mut in_string = false;
    let mut escaped = false;
    for (at, &b) in json.iter().enumerate() {
        if in_string {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_string = false;
            }
            continue;
        }
        match b {
            b'"' => in_string = true,
            b'[' | b'{' => {
                depth += 1;
                if depth > cap {
                    return Some(at);
                }
            }
            b']' | b'}' => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
    None
}

/// Reads the AST JSON of the worker's `--ast-json` mode.
///
/// On success the notes say which refused kinds (`EQV0108`) and ignored kinds (`EQV0109`) the file
/// holds, with the first position and the count. The reader reads every kind of the inventory;
/// the mapping decides what it walks and refuses (`EQV0101`) through `Ast::node`.
///
/// # Errors
///
/// `EQV0106` if the nesting is above [`MAX_DEPTH`] (checked before the text is parsed),
/// `EQV0104` if the text is not what the serializer writes, `EQV0102` for a kind that is not in
/// the inventory of the pinned slang, `EQV0105` for a link to a symbol the file must hold and
/// does not, `EQV0107` for a constant that is not in slang's printed form, and `EQV0110` if the
/// thread cannot be started.
pub fn read(json: &[u8]) -> Result<(Ast, Vec<Diagnostic>), Vec<Diagnostic>> {
    if let Some(at) = nesting_exceeds(json, MAX_DEPTH) {
        return Err(vec![Diagnostic::new(
            EQV0106,
            format!("the slang AST JSON nests deeper than {MAX_DEPTH} levels at byte {at}"),
        )]);
    }
    // The parser needs a stack for the deepest nesting. The thread is joined before `read`
    // returns, so the result does not depend on scheduling; the input is copied once because a
    // thread that is not scoped needs its own bytes.
    let owned = json.to_vec();
    let spawned = std::thread::Builder::new()
        .stack_size(STACK_BYTES)
        .spawn(move || parse(&owned))
        .map(std::thread::JoinHandle::join);
    match spawned {
        Ok(Ok(result)) => result,
        // A panic of the reader is a bug that the caller must see.
        Ok(Err(panic)) => std::panic::resume_unwind(panic),
        Err(e) => Err(vec![Diagnostic::new(
            EQV0110,
            format!("cannot start the thread to read the slang AST JSON: {e}"),
        )]),
    }
}

/// A parsed JSON value. Objects keep their member order; a repeated key is an error.
enum Tree {
    Null,
    Bool(bool),
    Num(String),
    Str(String),
    Arr(Vec<Tree>),
    Obj(Vec<(String, Tree)>),
}

impl Tree {
    fn as_str(&self) -> Option<&str> {
        match self {
            Tree::Str(s) => Some(s),
            _ => None,
        }
    }

    fn as_u64(&self) -> Option<u64> {
        match self {
            Tree::Num(n) => n.parse().ok(),
            _ => None,
        }
    }
}

struct TreeVisitor;

impl<'de> Visitor<'de> for TreeVisitor {
    type Value = Tree;

    fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("a JSON value")
    }

    fn visit_unit<E: de::Error>(self) -> Result<Tree, E> {
        Ok(Tree::Null)
    }

    fn visit_bool<E: de::Error>(self, v: bool) -> Result<Tree, E> {
        Ok(Tree::Bool(v))
    }

    fn visit_i64<E: de::Error>(self, v: i64) -> Result<Tree, E> {
        Ok(Tree::Num(v.to_string()))
    }

    fn visit_u64<E: de::Error>(self, v: u64) -> Result<Tree, E> {
        Ok(Tree::Num(v.to_string()))
    }

    fn visit_f64<E: de::Error>(self, v: f64) -> Result<Tree, E> {
        serde_json::Number::from_f64(v)
            .map(|n| Tree::Num(n.to_string()))
            .ok_or_else(|| E::custom("a number that is not finite"))
    }

    fn visit_str<E: de::Error>(self, v: &str) -> Result<Tree, E> {
        Ok(Tree::Str(v.to_owned()))
    }

    fn visit_string<E: de::Error>(self, v: String) -> Result<Tree, E> {
        Ok(Tree::Str(v))
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Tree, A::Error> {
        let mut out = Vec::new();
        while let Some(item) = seq.next_element::<Tree>()? {
            out.push(item);
        }
        Ok(Tree::Arr(out))
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Tree, A::Error> {
        let mut out: Vec<(String, Tree)> = Vec::new();
        let mut seen = std::collections::HashSet::new();
        while let Some(key) = map.next_key::<String>()? {
            if !seen.insert(key.clone()) {
                return Err(de::Error::custom(format!(
                    "the key `{key}` is repeated in one object"
                )));
            }
            out.push((key, map.next_value::<Tree>()?));
        }
        Ok(Tree::Obj(out))
    }
}

impl<'de> Deserialize<'de> for Tree {
    fn deserialize<D: de::Deserializer<'de>>(d: D) -> Result<Tree, D::Error> {
        d.deserialize_any(TreeVisitor)
    }
}

fn malformed(message: impl Into<String>) -> Vec<Diagnostic> {
    vec![Diagnostic::new(EQV0104, message)]
}

fn parse(json: &[u8]) -> Result<(Ast, Vec<Diagnostic>), Vec<Diagnostic>> {
    let mut de = serde_json::Deserializer::from_slice(json);
    de.disable_recursion_limit();
    let value = Tree::deserialize(&mut de)
        .map_err(|e| malformed(format!("the slang AST JSON does not parse: {e}")))?;
    de.end()
        .map_err(|e| malformed(format!("the slang AST JSON has text after its end: {e}")))?;
    let Tree::Obj(top) = value else {
        return Err(malformed("the slang AST JSON is not an object"));
    };
    let (mut design, mut definitions) = (None, None);
    for (key, v) in top {
        match key.as_str() {
            "design" => design = Some(v),
            "definitions" => definitions = Some(v),
            other => {
                return Err(malformed(format!(
                    "the slang AST JSON has the member `{other}`, which the serializer does not write at the top"
                )));
            }
        }
    }
    let design = design.ok_or_else(|| malformed("the slang AST JSON has no member `design`"))?;
    let Some(Tree::Arr(definitions)) = definitions else {
        return Err(malformed("`definitions` is missing or is not an array"));
    };
    let mut b = Builder::default();
    let Value::Node(root) = b.value("design", design, 0).map_err(|d| vec![d])? else {
        return Err(malformed("`design` is not a node"));
    };
    if b.nodes[root.index()].kind != "Root" {
        return Err(malformed("`design` is not the node `Root`"));
    }
    let mut defs = Vec::new();
    for d in definitions {
        match b.value("definitions", d, 0).map_err(|e| vec![e])? {
            Value::Node(id) => defs.push(id),
            _ => return Err(malformed("an entry of `definitions` is not a node")),
        }
    }
    let mut roots = vec![root];
    roots.extend(&defs);
    b.resolve(&roots)?;
    let notes = b.notes();
    let mut ast = Ast {
        root,
        definitions: defs,
        files: b.files,
        nodes: b.nodes,
        ifaces: crate::iface_refs::Ifaces::default(),
    };
    crate::iface_refs::resolve(&mut ast).map_err(|d| vec![d])?;
    crate::iface_types::resolve(&mut ast);
    Ok((ast, notes))
}

/// The arena under construction.
#[derive(Default)]
struct Builder {
    nodes: Vec<Node>,
    files: Vec<String>,
    file_index: HashMap<String, u32>,
    by_addr: HashMap<u64, NodeId>,
    /// Refused kinds: the count and the first position. Ordered for the notes.
    refused: BTreeMap<(&'static str, String), (u64, Option<Span>)>,
    /// Ignored kinds, as `refused`.
    ignored: BTreeMap<(&'static str, String), (u64, Option<Span>)>,
}

impl Builder {
    fn file(&mut self, path: &str) -> Result<u32, Diagnostic> {
        if let Some(&i) = self.file_index.get(path) {
            return Ok(i);
        }
        let i = u32::try_from(self.files.len())
            .map_err(|_| Diagnostic::new(EQV0104, "too many source files"))?;
        self.files.push(path.to_owned());
        self.file_index.insert(path.to_owned(), i);
        Ok(i)
    }

    /// `depth` counts the lists and plain objects around this value inside the node.
    fn value(&mut self, key: &str, v: Tree, depth: usize) -> Result<Value, Diagnostic> {
        if depth >= MAX_VALUE_DEPTH && matches!(v, Tree::Arr(_) | Tree::Obj(_)) {
            return Err(Diagnostic::new(
                EQV0106,
                format!(
                    "`{key}` nests lists or objects deeper than {MAX_VALUE_DEPTH} levels inside one node"
                ),
            ));
        }
        Ok(match v {
            Tree::Null => Value::Null,
            Tree::Bool(b) => Value::Bool(b),
            Tree::Num(n) => Value::Num(n),
            Tree::Str(s) => string_value(key, s)?,
            Tree::Arr(items) => {
                let mut out = Vec::new();
                for item in items {
                    out.push(self.value(key, item, depth + 1)?);
                }
                Value::List(out)
            }
            Tree::Obj(map) => {
                if map.iter().any(|(k, v)| k == "kind" && v.as_str().is_some()) {
                    Value::Node(self.node(map)?)
                } else {
                    let mut out = Vec::new();
                    for (k, item) in map {
                        let v = self.value(&k, item, depth + 1)?;
                        out.push((k, v));
                    }
                    Value::Obj(out)
                }
            }
        })
    }

    #[allow(clippy::too_many_lines, reason = "one pass over the members of a node")]
    fn node(&mut self, map: Vec<(String, Tree)>) -> Result<NodeId, Diagnostic> {
        let mut kind = String::new();
        let mut name = String::new();
        let mut addr = None;
        let mut pos = Position::default();
        let mut rest = Vec::new();
        for (k, v) in map {
            match (k.as_str(), v) {
                ("kind", Tree::Str(s)) => kind = s,
                ("name", Tree::Str(s)) => name = s,
                ("addr", v) => {
                    addr = Some(
                        v.as_u64()
                            .ok_or_else(|| Diagnostic::new(EQV0104, "`addr` is not a count"))?,
                    );
                }
                ("name", _) => return Err(Diagnostic::new(EQV0104, "`name` is not a string")),
                (
                    "source_file"
                    | "source_file_start"
                    | "source_file_end"
                    | "source_line"
                    | "source_line_start"
                    | "source_line_end"
                    | "source_column"
                    | "source_column_start"
                    | "source_column_end",
                    v,
                ) => pos.set(&k, &v)?,
                (_, v) => rest.push((k, v)),
            }
        }
        let span = match pos.finish()? {
            Some((file, a, b, c, d)) => Some(Span {
                file: self.file(&file)?,
                line: a,
                column: b,
                end_line: c,
                end_column: d,
            }),
            None => None,
        };
        if let Some(a) = addr
            && let Some(&seen) = self.by_addr.get(&a)
        {
            // The same symbol or type written again (a type is written in full at each use).
            let first = &self.nodes[seen.index()];
            return if first.kind == kind && first.name == name && first.span == span {
                Ok(seen)
            } else {
                Err(Diagnostic::new(
                    EQV0104,
                    format!(
                        "one address names `{kind}` `{name}` and `{}` `{}`, or the same node at two positions",
                        first.kind, first.name
                    ),
                ))
            };
        }
        let (context, support) = classify(&kind, addr.is_some())?;
        let refused = !matches!(support, Support::Supported | Support::Ignored);
        let table = match support {
            Support::Supported => None,
            Support::Ignored => Some(&mut self.ignored),
            _ => Some(&mut self.refused),
        };
        if let Some(table) = table {
            table.entry((context, kind.clone())).or_insert((0, span)).0 += 1;
        }
        let id = NodeId(
            u32::try_from(self.nodes.len())
                .map_err(|_| Diagnostic::new(EQV0104, "too many nodes"))?,
        );
        self.nodes.push(Node {
            context,
            kind,
            name,
            span,
            refused,
            addr,
            fields: Vec::new(),
        });
        if let Some(a) = addr {
            self.by_addr.insert(a, id);
        }
        let mut fields = Vec::new();
        for (k, v) in rest {
            let v = self.value(&k, v, 0)?;
            fields.push((k, v));
        }
        self.nodes[id.index()].fields = fields;
        Ok(id)
    }

    /// Points every link at its node. A strict link that names no node is `EQV0105`, for the
    /// nodes that the walk from the root and the definitions reaches without passing a member
    /// `connections`: slang writes the body of identical instances once, so a port inside
    /// `connections` can link into a body the file does not hold. A node that is met under
    /// `connections` first and elsewhere later is reached by the walk and checked.
    fn resolve(&mut self, roots: &[NodeId]) -> Result<(), Vec<Diagnostic>> {
        self.package_parameter_aliases();
        self.type_parameter_aliases(roots);
        for node in &mut self.nodes {
            for (_, v) in &mut node.fields {
                point(v, &self.by_addr);
            }
        }
        let mut checked = vec![false; self.nodes.len()];
        let mut stack: Vec<NodeId> = roots.iter().rev().copied().collect();
        while let Some(id) = stack.pop() {
            if std::mem::replace(&mut checked[id.index()], true) {
                continue;
            }
            for (key, v) in &self.nodes[id.index()].fields {
                if key != "connections" {
                    children(v, &mut stack);
                }
            }
        }
        let mut failures = Vec::new();
        let mut total = 0usize;
        for (i, node) in self.nodes.iter().enumerate() {
            if !checked[i] {
                continue;
            }
            let owner = format!("{}::{} `{}`", node.context, node.kind, node.name);
            for (key, v) in &node.fields {
                check_links(key, v, &owner, &mut failures, &mut total);
            }
        }
        if failures.is_empty() {
            return Ok(());
        }
        if total > failures.len() {
            failures.push(Diagnostic::new(
                EQV0105,
                format!(
                    "{} further links name no symbol of the file",
                    total - failures.len()
                ),
            ));
        }
        Err(failures)
    }

    /// Points the type of each type parameter of a package (`localparam type`, IEEE 1800-2023
    /// 6.20.3) at the parameter. slang writes the parameter as a member of the package and links
    /// each declaration of the type to an alias the file does not hold, named
    /// `<package>::<parameter>`. Packages share one name space (26.2, 3.13), so the name says which
    /// parameter it is; a name that two packages or members of the file have names none.
    fn package_parameter_aliases(&mut self) {
        let mut params: HashMap<String, Option<NodeId>> = HashMap::new();
        for p in self.nodes.iter().filter(|n| n.kind == "Package") {
            let mut kids = Vec::new();
            for (k, v) in &p.fields {
                if k == "members" {
                    children(v, &mut kids);
                }
            }
            for m in kids {
                let n = &self.nodes[m.index()];
                if n.kind == "TypeParameter" {
                    params
                        .entry(format!("{}::{}", p.name, n.name))
                        .and_modify(|e| *e = None)
                        .or_insert(Some(m));
                }
            }
        }
        if params.is_empty() {
            return;
        }
        let mut found = Vec::new();
        for n in &self.nodes {
            for (_, v) in &n.fields {
                alias_links(v, &mut |l: &Link| {
                    if let Some(Some(p)) = params.get(&l.name)
                        && !self.by_addr.contains_key(&l.addr)
                    {
                        found.push((l.addr, *p));
                    }
                });
            }
        }
        self.by_addr.extend(found);
    }

    /// Points the type of each type parameter at the parameter. slang writes a type parameter
    /// (IEEE 1800-2023 6.20.3) as a member `TypeParameter` of the instance body with its type,
    /// and every declaration of that type as a link to an alias type that the file does not
    /// hold, named `<body>.<parameter>`. A parameter is visible only in its own body, so an
    /// unresolved link of that name met inside an instance body named `<body>` that has the
    /// member, or inside a body nested in it, is the alias of that member; the alias address then names the member everywhere.
    /// The port connections of an instance whose body slang shares with another instance (the
    /// body is a link) carry an alias of their own; a link of that name met inside the
    /// connections of an instance is the alias of the member of its body. An address that two
    /// members would claim is left unresolved (an instance inside a body of its own name claims
    /// both). One walk over the nodes the roots reach: `O(nodes + links)`.
    fn type_parameter_aliases(&mut self, roots: &[NodeId]) {
        let mut found: HashMap<u64, Option<NodeId>> = HashMap::new();
        // (node, index of the enclosing instance body in `scopes`).
        let mut scopes: Vec<(String, HashMap<String, NodeId>, Option<usize>)> = Vec::new();
        let mut seen = vec![false; self.nodes.len()];
        // (node, index of the enclosing instance body in `scopes`, the body of the instance
        // whose port connections hold the node).
        let mut stack: Vec<(NodeId, Option<usize>, Option<NodeId>)> =
            roots.iter().rev().map(|r| (*r, None, None)).collect();
        while let Some((id, scope, conn)) = stack.pop() {
            if std::mem::replace(&mut seen[id.index()], true) {
                continue;
            }
            let node = &self.nodes[id.index()];
            let scope = if node.kind == "InstanceBody" {
                let mut params = HashMap::new();
                if let Some((_, Value::List(members))) =
                    node.fields.iter().find(|(k, _)| k == "members")
                {
                    for m in members {
                        if let Value::Node(m) = m {
                            let n = &self.nodes[m.index()];
                            if n.kind == "TypeParameter" {
                                params.insert(n.name.clone(), *m);
                            }
                        }
                    }
                }
                scopes.push((node.name.clone(), params, scope));
                Some(scopes.len() - 1)
            } else {
                scope
            };
            let conn = if node.kind == "InstanceBody" {
                None
            } else {
                conn
            };
            // The body of an instance, inline or a link, for the links of its connections.
            let inst_body = (node.kind == "Instance")
                .then(|| node.fields.iter().find(|(k, _)| k == "body"))
                .flatten()
                .and_then(|(_, v)| match v {
                    Value::Node(b) => Some(*b),
                    Value::Link(l) => self.by_addr.get(&l.addr).copied(),
                    _ => None,
                })
                .filter(|b| self.nodes[b.index()].kind == "InstanceBody");
            for (key, v) in &node.fields {
                // Inside the connections of an instance the links name its body.
                let conn = match (inst_body, key.as_str()) {
                    (Some(b), "connections") => Some(b),
                    _ => conn,
                };
                if let Some(b) = conn {
                    let body = &self.nodes[b.index()];
                    alias_links(v, &mut |l: &Link| {
                        if self.by_addr.contains_key(&l.addr) {
                            return;
                        }
                        let Some((owner, name)) = l.name.rsplit_once('.') else {
                            return;
                        };
                        if owner != body.name {
                            return;
                        }
                        if let Some(p) = self.type_parameter(b, name) {
                            let e = found.entry(l.addr).or_insert(Some(p));
                            if *e != Some(p) {
                                *e = None;
                            }
                        }
                    });
                }
                let mut kids = Vec::new();
                children(v, &mut kids);
                stack.extend(kids.into_iter().rev().map(|k| (k, scope, conn)));
                // A body also sees the aliases of the parameters of the bodies that enclose it:
                // an instance in a generate block gives its parameter the type of a parameter
                // of the enclosing body.
                let mut at = scope;
                while let Some(s) = at {
                    let (body, params, parent) = &scopes[s];
                    at = *parent;
                    alias_links(v, &mut |l: &Link| {
                        if self.by_addr.contains_key(&l.addr) {
                            return;
                        }
                        let Some((owner, name)) = l.name.rsplit_once('.') else {
                            return;
                        };
                        if owner != body {
                            return;
                        }
                        if let Some(p) = params.get(name) {
                            let e = found.entry(l.addr).or_insert(Some(*p));
                            if *e != Some(*p) {
                                *e = None;
                            }
                        }
                    });
                }
            }
        }
        for (addr, target) in found {
            if let Some(t) = target {
                self.by_addr.insert(addr, t);
            }
        }
    }

    /// The member `TypeParameter` named `name` of the instance body `body`.
    fn type_parameter(&self, body: NodeId, name: &str) -> Option<NodeId> {
        let Some((_, Value::List(members))) = self.nodes[body.index()]
            .fields
            .iter()
            .find(|(k, _)| k == "members")
        else {
            return None;
        };
        members.iter().find_map(|m| match m {
            Value::Node(m) => {
                let n = &self.nodes[m.index()];
                (n.kind == "TypeParameter" && n.name == name).then_some(*m)
            }
            _ => None,
        })
    }

    /// One note per refused kind (`EQV0108`) and per ignored kind (`EQV0109`), in order.
    fn notes(&self) -> Vec<Diagnostic> {
        let files = &self.files;
        let one = |code: craft_api::diag::Code,
                   what: &str,
                   entry: (&(&'static str, String), &(u64, Option<Span>))| {
            let ((context, kind), (count, span)) = entry;
            let at = span.map_or_else(String::new, |s| {
                format!(
                    " at {}:{}:{}",
                    files.get(s.file as usize).map_or("?", String::as_str),
                    s.line,
                    s.column
                )
            });
            Diagnostic::new(
                code,
                format!(
                    "the file holds the slang construct `{context}::{kind}`, which the equivalence RTL mapping {what} (read {}{at})",
                    craft_api::coverage::times(*count)
                ),
            )
        };
        self.refused
            .iter()
            .map(|e| one(EQV0108, "refuses", e))
            .chain(
                self.ignored
                    .iter()
                    .map(|e| one(EQV0109, "reads and drops", e)),
            )
            .collect()
    }
}

/// The enum of a kind and how the mapping treats it. A symbol (a node with an address) is read in
/// `SymbolKind`; others in the first enum of [`NODE_ENUMS`] that has the value.
fn classify(kind: &str, symbol: bool) -> Result<(&'static str, Support), Diagnostic> {
    let order: &[&str] = if symbol { &["SymbolKind"] } else { NODE_ENUMS };
    for &context in order {
        if let Some(s) = crate::constructs::support(context, kind) {
            return Ok((context, s));
        }
    }
    // The error names the kind through the construct table, which says it is not in the inventory.
    let tried = order.first().copied().unwrap_or("SymbolKind");
    match crate::constructs::check(tried, kind) {
        Err(d) if d.code().as_str() == EQV0102.as_str() => Err(d),
        _ => Err(Diagnostic::new(
            EQV0102,
            format!("`{kind}` is not a kind of the pinned slang inventory"),
        )),
    }
}

/// File, line, column, end line and end column.
type Located = (String, u32, u32, u32, u32);

/// The source position members of a node, collected until the node is complete.
#[derive(Default)]
struct Position {
    file: Option<String>,
    line: Option<u32>,
    column: Option<u32>,
    end_line: Option<u32>,
    end_column: Option<u32>,
    any: bool,
}

impl Position {
    fn set(&mut self, key: &str, v: &Tree) -> Result<(), Diagnostic> {
        self.any = true;
        let bad = || Diagnostic::new(EQV0104, format!("`{key}` is not in the form slang writes"));
        match key {
            "source_file" | "source_file_start" => {
                self.file = Some(v.as_str().ok_or_else(bad)?.to_owned());
            }
            "source_file_end" => {
                v.as_str().ok_or_else(bad)?;
            }
            _ => {
                let n = v
                    .as_u64()
                    .and_then(|n| u32::try_from(n).ok())
                    .ok_or_else(bad)?;
                match key {
                    "source_line" | "source_line_start" => self.line = Some(n),
                    "source_column" | "source_column_start" => self.column = Some(n),
                    "source_line_end" => self.end_line = Some(n),
                    _ => self.end_column = Some(n),
                }
            }
        }
        Ok(())
    }

    /// The span, `None` if the node has no position members, an error if it has only some.
    fn finish(self) -> Result<Option<Located>, Diagnostic> {
        if !self.any {
            return Ok(None);
        }
        match (self.file, self.line, self.column) {
            (Some(f), Some(l), Some(c)) => Ok(Some((
                f,
                l,
                c,
                self.end_line.unwrap_or(l),
                self.end_column.unwrap_or(c),
            ))),
            _ => Err(Diagnostic::new(
                EQV0104,
                "a node has some of its source position members, not file, line and column",
            )),
        }
    }
}

/// The value of a string member: a link, a constant or plain text.
fn string_value(key: &str, s: String) -> Result<Value, Diagnostic> {
    if LINK_MEMBERS.contains(&key) {
        let digits = s.bytes().take_while(u8::is_ascii_digit).count();
        if digits > 0 && s.as_bytes().get(digits) == Some(&b' ') {
            let addr = s[..digits].parse::<u64>().map_err(|_| {
                Diagnostic::new(EQV0104, format!("the address of `{key}` is too large"))
            })?;
            return Ok(Value::Link(Link::new(
                addr,
                STRICT_LINKS.contains(&key),
                s[digits + 1..].to_owned(),
            )));
        }
    }
    if CONSTANT_MEMBERS.contains(&key) {
        if !is_printed_constant(&s) {
            return Err(Diagnostic::new(
                EQV0107,
                format!("`{key}` holds `{s}`, which is not a constant in the form slang prints"),
            ));
        }
        return Ok(Value::Const(s));
    }
    Ok(Value::Str(s))
}

fn point(v: &mut Value, by_addr: &HashMap<u64, NodeId>) {
    match v {
        Value::Link(l) => l.set_target(by_addr.get(&l.addr).copied()),
        Value::List(items) => items.iter_mut().for_each(|i| point(i, by_addr)),
        Value::Obj(items) => items.iter_mut().for_each(|(_, i)| point(i, by_addr)),
        _ => {}
    }
}

/// Calls `f` on every link in `v`.
fn alias_links(v: &Value, f: &mut impl FnMut(&Link)) {
    match v {
        Value::Link(l) => f(l),
        Value::List(items) => items.iter().for_each(|i| alias_links(i, f)),
        Value::Obj(items) => items.iter().for_each(|(_, i)| alias_links(i, f)),
        _ => {}
    }
}

fn children(v: &Value, out: &mut Vec<NodeId>) {
    match v {
        Value::Node(id) => out.push(*id),
        Value::List(items) => items.iter().for_each(|i| children(i, out)),
        Value::Obj(items) => items.iter().for_each(|(_, i)| children(i, out)),
        _ => {}
    }
}

fn check_links(
    key: &str,
    v: &Value,
    owner: &str,
    failures: &mut Vec<Diagnostic>,
    total: &mut usize,
) {
    match v {
        Value::Link(l) if l.strict && l.is_unresolved() => {
            *total += 1;
            if failures.len() < MAX_LISTED {
                failures.push(Diagnostic::new(
                    EQV0105,
                    format!(
                        "`{key}` of {owner} links to `{}`, which the file does not hold",
                        l.name
                    ),
                ));
            }
        }
        Value::List(items) => items
            .iter()
            .for_each(|i| check_links(key, i, owner, failures, total)),
        Value::Obj(items) => items
            .iter()
            .for_each(|(k, i)| check_links(k, i, owner, failures, total)),
        _ => {}
    }
}

/// True if `s` is a constant in a form slang prints: a decimal integer, a real, a based literal
/// with the digits of its base (`4'b10x1`, `-4'sd8`, `'hff`), an unbased unsized literal (`'1`),
/// a time (`10ns`), a quoted string, `null`, `$`, `<unset>` (a value slang did not evaluate), or
/// an assignment pattern `'{c, c, ...}` of such constants.
#[must_use]
pub fn is_printed_constant(s: &str) -> bool {
    if matches!(s, "null" | "$" | "<unset>") {
        return true;
    }
    if s.len() >= 2 && s.starts_with('"') && s.ends_with('"') {
        return true;
    }
    if let Some(inner) = s.strip_prefix("'{").and_then(|r| r.strip_suffix('}')) {
        return split_top(inner)
            .is_some_and(|parts| parts.iter().all(|p| is_printed_constant(p.trim())));
    }
    let unsigned = s.strip_prefix('-').unwrap_or(s);
    if let Some(rest) = unsigned.strip_prefix('\'') {
        return (s.len() == unsigned.len() && matches!(rest, "0" | "1" | "x" | "X" | "z" | "Z"))
            || based(rest);
    }
    if let Some(at) = unsigned.find('\'') {
        let (size, rest) = unsigned.split_at(at);
        return !size.is_empty()
            && size.bytes().all(|b| b.is_ascii_digit())
            && size.bytes().any(|b| b != b'0')
            && based(&rest[1..]);
    }
    if unsigned.is_empty() {
        return false;
    }
    if unsigned.bytes().all(|b| b.is_ascii_digit()) {
        return true;
    }
    is_real(unsigned) || is_time(unsigned)
}

/// The parts of `s` between the commas outside braces and quotes; an empty text has no parts.
/// `None` if the braces or quotes do not close.
fn split_top(s: &str) -> Option<Vec<&str>> {
    if s.trim().is_empty() {
        return Some(Vec::new());
    }
    let mut parts = Vec::new();
    let (mut depth, mut start, mut quoted, mut escaped) = (0usize, 0usize, false, false);
    for (at, c) in s.char_indices() {
        if quoted {
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == '"' {
                quoted = false;
            }
            continue;
        }
        match c {
            '"' => quoted = true,
            '{' => depth += 1,
            '}' => depth = depth.checked_sub(1)?,
            ',' if depth == 0 => {
                parts.push(&s[start..at]);
                start = at + 1;
            }
            _ => {}
        }
    }
    if depth != 0 || quoted {
        return None;
    }
    parts.push(&s[start..]);
    Some(parts)
}

/// `[sS]?[bBoOdDhH]<digits>`.
fn based(s: &str) -> bool {
    let s = s.strip_prefix(['s', 'S']).unwrap_or(s);
    let mut chars = s.chars();
    let Some(base) = chars.next() else {
        return false;
    };
    let digits = chars.as_str();
    if digits.is_empty() {
        return false;
    }
    let unknown = |c: char| matches!(c, 'x' | 'X' | 'z' | 'Z' | '?');
    let ok = |c: char| {
        c == '_'
            || unknown(c)
            || match base {
                'b' | 'B' => matches!(c, '0' | '1'),
                'o' | 'O' => ('0'..='7').contains(&c),
                'd' | 'D' => c.is_ascii_digit(),
                _ => c.is_ascii_hexdigit(),
            }
    };
    if !matches!(base, 'b' | 'B' | 'o' | 'O' | 'd' | 'D' | 'h' | 'H') {
        return false;
    }
    digits.chars().all(ok) && digits.chars().any(|c| c != '_')
}

/// `<digits>.<digits>`, with an optional exponent, or `<digits>e<exponent>`.
fn is_real(s: &str) -> bool {
    let (mantissa, exponent) = match s.find(['e', 'E']) {
        Some(at) => (&s[..at], Some(&s[at + 1..])),
        None => (s, None),
    };
    let digits = |t: &str| !t.is_empty() && t.bytes().all(|b| b.is_ascii_digit());
    let mantissa_ok = match mantissa.split_once('.') {
        Some((a, b)) => digits(a) && digits(b),
        None => exponent.is_some() && digits(mantissa),
    };
    let exponent_ok = exponent.is_none_or(|e| digits(e.strip_prefix(['+', '-']).unwrap_or(e)));
    mantissa_ok && exponent_ok && (mantissa.contains('.') || exponent.is_some())
}

/// `<number><unit>` with the units of IEEE 1800-2023 5.8.
fn is_time(s: &str) -> bool {
    for unit in ["fs", "ps", "ns", "us", "ms", "s"] {
        if let Some(n) = s.strip_suffix(unit) {
            return !n.is_empty()
                && n.bytes().all(|b| b.is_ascii_digit() || b == b'.')
                && n.bytes().any(|b| b.is_ascii_digit());
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn constants_in_printed_form() {
        for ok in [
            "0",
            "-3",
            "4'b10x1",
            "8'd0",
            "'1",
            "'hFF",
            "12'sh0f_f",
            "2.5",
            "1e9",
            "1.5E-3",
            "10ns",
            "\"abc\"",
            "null",
            "4'bzzzz",
            "32'd4294967295",
            "-4'sd8",
            "<unset>",
            "'{}",
            "'{8'd1,8'd2}",
            "'{1'b1,'{2'd3,\"a,b\"}}",
        ] {
            assert!(is_printed_constant(ok), "{ok}");
        }
        for bad in [
            "", "-", "4'b102", "4'q1", "'", "0x10", "abc", "4'", "'b", "1.", ".5", "e5", "'2",
            "8'o9", "0'b1", "1'b_", "-null", "-'1", "'{8'd1", "'{8'd1,}", "'{8'q1}", "'{\"a}",
            "<unset", "-",
        ] {
            assert!(!is_printed_constant(bad), "{bad}");
        }
    }

    #[test]
    fn nesting_ignores_strings_and_escapes() {
        assert_eq!(nesting_exceeds(b"[[[", 2), Some(2));
        assert_eq!(nesting_exceeds(b"[\"[[[[\"]", 2), None);
        // An escaped quote does not end the string.
        assert_eq!(nesting_exceeds(b"[\"\\\"[[[[\"]", 2), None);
        // A backslash escaped before the quote does.
        assert_eq!(nesting_exceeds(b"[\"\\\\\"[[", 2), Some(6));
        assert_eq!(nesting_exceeds(b"[[]][[]]", 2), None);
    }
}
